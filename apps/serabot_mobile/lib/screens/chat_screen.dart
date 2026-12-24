import 'dart:async';

import 'package:material_ui/material_ui.dart';
import 'package:flutter/services.dart';

import '../computer_models.dart';
import '../api_client.dart';
import '../app_state.dart';
import '../chat_controller.dart';
import '../chat_models.dart';
import '../chat_scroll.dart';
import '../collections_models.dart';
import '../device.dart';
import '../markdown.dart';
import '../models.dart';
import '../preview_pane.dart';
import '../widgets.dart';
import 'computer_cards.dart';
import 'trace_sheet.dart';
import 'turn_memory_view.dart';

class ChatScreen extends StatefulWidget {
  const ChatScreen({
    super.key,
    required this.app,
    required this.conversation,
    required this.device,
  });

  final AppState app;
  final ConversationSummary conversation;
  final DeviceActions device;

  @override
  State<ChatScreen> createState() => _ChatScreenState();
}

class _ChatScreenState extends State<ChatScreen> {
  late final ChatController chat;
  final _scroll = ScrollController();
  bool _sawLive = false;
  bool _atBottom = true;
  int _unseen = 0;
  int _lastCount = 0;
  String? _lastHeadId;
  final Set<String> _busyApprovals = <String>{};
  final Set<String> _busyCards = <String>{};
  bool _showOtherApprovals = false;
  bool _pinsExpanded = false;

  @override
  void initState() {
    super.initState();
    chat =
        ChatController(
            widget.conversation.id,
            widget.app.client,
            widget.app,
            draftStore: DraftStore(),
          )
          ..load()
          ..restoreDraft();
    _scroll.addListener(_onScroll);
    chat.addListener(_onChat);
  }

  @override
  void dispose() {
    chat.removeListener(_onChat);
    _scroll.removeListener(_onScroll);
    _scroll.dispose();
    chat.dispose();
    super.dispose();
  }

  void _onScroll() {
    if (!_scroll.hasClients || !mounted) {
      return;
    }
    final near = nearBottom(_scroll.position.pixels);
    if (near != _atBottom || (near && _unseen != 0)) {
      setState(() {
        _atBottom = near;
        if (near) {
          _unseen = 0;
        }
      });
    }
  }

  void _onChat() {
    final msgs = chat.messages;
    final count = msgs.length;
    final headId = msgs.isEmpty ? null : msgs.first.id;
    final delta = computeUnseenDelta(
      previousHeadId: _lastHeadId,
      previousCount: _lastCount,
      headId: headId,
      isUserFlags: [for (final m in msgs) m.role == MessageRole.user],
    );
    final unseen = nextUnseen(
      unseen: _unseen,
      previousCount: _lastCount,
      count: count,
      atBottom: _atBottom,
      prepended: delta.prepended,
      incomingReplies: delta.incomingReplies,
    );
    _lastCount = count;
    _lastHeadId = headId;
    if (unseen != _unseen && mounted) {
      setState(() => _unseen = unseen);
    }
  }

  void _jumpToLatest() {
    if (_scroll.hasClients) {
      final duration = motionDuration(
        context,
        const Duration(milliseconds: 250),
      );
      if (duration == Duration.zero) {
        _scroll.jumpTo(0);
      } else {
        _scroll.animateTo(0, duration: duration, curve: Curves.easeOut);
      }
    }
    setState(() {
      _atBottom = true;
      _unseen = 0;
    });
  }

  String? _actionLabel(ChatAction action) => switch (action) {
    ChatAction.retry => 'Retry',
    ChatAction.reconnect => 'Reconnect',
    ChatAction.keys => 'AI keys',
    ChatAction.none => null,
  };

  Future<void> _onErrorAction(BuildContext context) async {
    switch (chat.errorAction) {
      case ChatAction.retry:
        if (chat.sendFailed && chat.draft.trim().isNotEmpty) {
          await chat.send(chat.draft);
        } else {
          await chat.load();
        }
      case ChatAction.reconnect:
        await chat.load();
      case ChatAction.keys:
        if (!context.mounted) {
          return;
        }
        await showDialog<void>(
          context: context,
          builder: (context) => AlertDialog(
            title: const Text('AI keys'),
            content: const Text(
              'Provider keys are saved in the Windows app, under AI keys. Add or replace the key there, then try this message again.',
            ),
            actions: [
              TextButton(
                onPressed: () => Navigator.pop(context),
                child: const Text('OK'),
              ),
            ],
          ),
        );
      case ChatAction.none:
        break;
    }
  }

  Future<void> _download(
    String name,
    Future<List<int>> Function() fetch,
  ) async {
    final messenger = ScaffoldMessenger.of(context);
    try {
      final bytes = await fetch();
      await widget.device.shareFile(name, bytes);
    } on ApiException catch (e) {
      messenger.showSnackBar(SnackBar(content: Text(e.messageForUser())));
    } catch (_) {
      messenger.showSnackBar(
        const SnackBar(content: Text('Could not open the file.')),
      );
    }
  }

  Future<void> _modelSheet() async {
    await chat.loadCatalog();
    if (!mounted) {
      return;
    }
    await showModalBottomSheet<void>(
      context: context,
      showDragHandle: true,
      isScrollControlled: true,
      builder: (_) => ModelSheet(chat: chat),
    );
  }

  /// Opens the verifiable source quote behind a `[cite:...]` handle (0.75.4).
  Future<void> _openCitation(CitationHandle handle) async {
    await showModalBottomSheet<void>(
      context: context,
      showDragHandle: true,
      isScrollControlled: true,
      builder: (_) => CitationSheet(
        client: widget.app.client,
        handle: handle,
      ),
    );
  }

  void _filesSheet() {
    showModalBottomSheet<void>(
      context: context,
      showDragHandle: true,
      builder: (_) => ListenableBuilder(
        listenable: chat,
        builder: (context, _) => FilesSheet(
          entries: chat.library,
          onOpen: (e) =>
              _download(e.label, () => widget.app.client.artifactBytes(e.hash)),
          // 0.28.0: documents the server can render open in a preview pane;
          // the share action stays as the fallback.
          onPreview: (e) => showArtifactPreviewSheet(
            context,
            client: widget.app.client,
            entry: e,
            onFallback: () {
              Navigator.pop(context);
              _download(e.label, () => widget.app.client.artifactBytes(e.hash));
            },
          ),
        ),
      ),
    );
  }

  Future<void> _decideApproval(ApprovalItem item, ApprovalDecision d) async {
    setState(() => _busyApprovals.add(item.id));
    try {
      await chat.decide(item.id, d);
    } on ApiException catch (e) {
      if (mounted) {
        ScaffoldMessenger.of(context)
            .showSnackBar(SnackBar(content: Text(e.messageForUser())));
      }
    } finally {
      if (mounted) {
        setState(() => _busyApprovals.remove(item.id));
      }
    }
  }

  Widget _approvalsSection(BuildContext context) {
    final all = widget.app.approvals;
    if (all.isEmpty) {
      return const SizedBox.shrink();
    }
    final stepIds = chat.activity.steps
        .map((s) => s.approvalId)
        .whereType<String>()
        .toSet();
    final inThread = all
        .where(
          (a) =>
              a.conversationId == widget.conversation.id ||
              stepIds.contains(a.id),
        )
        .toList();
    final other = all.where((a) => !inThread.contains(a)).toList();

    return Padding(
      padding: const EdgeInsets.fromLTRB(12, 0, 12, 8),
      child: Column(
        mainAxisSize: MainAxisSize.min,
        children: [
          for (final a in inThread)
            _InlineApprovalCard(
              item: a,
              busy: _busyApprovals.contains(a.id),
              onDecide: (d) => _decideApproval(a, d),
            ),
          if (other.isNotEmpty)
            _OtherApprovalsBanner(
              approvals: other,
              expanded: _showOtherApprovals,
              busyIds: _busyApprovals,
              onToggle: () =>
                  setState(() => _showOtherApprovals = !_showOtherApprovals),
              onDecide: _decideApproval,
            ),
        ],
      ),
    );
  }

  @override
  Widget build(BuildContext context) {
    final c = widget.conversation;
    return ListenableBuilder(
      listenable: Listenable.merge([chat, widget.app]),
      builder: (context, _) {
        if (widget.app.live) {
          _sawLive = true;
        }
        final reconnecting = _sawLive && !widget.app.live;
        final sel = chat.catalog?.selection;
        return Scaffold(
          appBar: AppBar(
            titleSpacing: 0,
            title: Row(
              children: [
                SeraAvatar(
                  label: c.displayTitle,
                  app: widget.app,
                  kind: 'conversations',
                  id: c.id,
                  version: c.avatarVersion,
                  radius: 16,
                ),
                const SizedBox(width: 10),
                Expanded(
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: [
                      Text(
                        c.displayTitle,
                        maxLines: 1,
                        overflow: TextOverflow.ellipsis,
                      ),
                      if (chat.needsReview)
                        Text(
                          'Needs review',
                          style: Theme.of(context).textTheme.bodySmall?.copyWith(
                            color: Theme.of(context).colorScheme.tertiary,
                            fontWeight: FontWeight.w600,
                          ),
                        )
                      else if (chat.running)
                        Text(
                          chat.progressElapsedSecs != null
                              ? 'Thinking \u00b7 ${chat.progressElapsedSecs}s'
                              : 'Working\u2026',
                          style: Theme.of(context).textTheme.bodySmall,
                        ),
                    ],
                  ),
                ),
              ],
            ),
            actions: [
              ActionChip(
                key: const Key('model-chip'),
                avatar: const Icon(Icons.auto_awesome, size: 16),
                label: Text(
                  sel == null ? 'Model' : (sel.isAuto ? 'Auto' : sel.model),
                  overflow: TextOverflow.ellipsis,
                ),
                onPressed: _modelSheet,
              ),
              IconButton(
                tooltip: 'Files',
                onPressed: _filesSheet,
                icon: Badge(
                  isLabelVisible: chat.library.isNotEmpty,
                  label: Text('${chat.library.length}'),
                  child: const Icon(Icons.folder_open),
                ),
              ),
              IconButton(
                tooltip: 'Tool trace',
                onPressed: () => showConversationTraceSheet(
                  context,
                  client: widget.app.client,
                  conversationId: widget.conversation.id,
                  title: c.displayTitle,
                ),
                icon: const Icon(Icons.timeline_outlined),
              ),
              PopupMenuButton<String>(
                key: const Key('chat-more-menu'),
                onSelected: (value) async {
                  if (value == 'auto-approve') {
                    await chat.setAutoApprove(!chat.autoApprove);
                  } else if (value == 'continue') {
                    await chat.continueTurn();
                  } else if (value == 'export-md' || value == 'export-json') {
                    final fmt = value == 'export-json' ? 'json' : 'md';
                    final ext = fmt == 'json' ? 'json' : 'md';
                    final messenger = ScaffoldMessenger.of(context);
                    try {
                      final bytes = await widget.app.client.exportConversation(
                        c.id,
                        format: fmt,
                      );
                      await widget.device.shareFile(
                        '${c.displayTitle.replaceAll(RegExp(r'[^a-zA-Z0-9_-]+'), '_')}.$ext',
                        bytes,
                      );
                    } on ApiException catch (e) {
                      if (mounted) {
                        messenger.showSnackBar(
                          SnackBar(content: Text(e.messageForUser())),
                        );
                      }
                    }
                  }
                },
                itemBuilder: (_) => [
                  CheckedPopupMenuItem<String>(
                    value: 'auto-approve',
                    checked: chat.autoApprove,
                    child: const Text('Auto-approve tools'),
                  ),
                  const PopupMenuItem<String>(
                    value: 'export-md',
                    child: Text('Export Markdown'),
                  ),
                  const PopupMenuItem<String>(
                    value: 'export-json',
                    child: Text('Export JSON'),
                  ),
                  if (chat.hitToolLimit)
                    const PopupMenuItem<String>(
                      value: 'continue',
                      child: Text('Continue turn'),
                    ),
                ],
              ),
            ],
          ),
          body: Column(
            children: [
              if (c.branchedFrom != null || chat.turnContext?.percent != null)
                Padding(
                  padding: const EdgeInsets.fromLTRB(12, 4, 12, 2),
                  child: Row(
                    children: [
                      if (c.branchedFrom != null)
                        Padding(
                          padding: const EdgeInsets.only(right: 8),
                          child: Chip(
                            key: const Key('branched-from-chip'),
                            avatar: const Icon(Icons.call_split, size: 14),
                            label: const Text('Branched'),
                            visualDensity: VisualDensity.compact,
                          ),
                        ),
                      if (chat.turnContext?.percent != null)
                        _ContextMeterPill(ctx: chat.turnContext!),
                    ],
                  ),
                ),
              if (chat.pins.isNotEmpty)
                _PinnedStrip(
                  pins: chat.pins,
                  expanded: _pinsExpanded,
                  onToggle: () =>
                      setState(() => _pinsExpanded = !_pinsExpanded),
                  onUnpin: (m) => chat.togglePin(m),
                  onJump: (m) {
                    final idx = chat.messages.indexWhere((x) => x.id == m.id);
                    if (idx >= 0 && _scroll.hasClients) {
                      final revIdx = chat.messages.length - 1 - idx;
                      _scroll.animateTo(
                        (revIdx * 96.0)
                            .clamp(0.0, _scroll.position.maxScrollExtent),
                        duration: const Duration(milliseconds: 250),
                        curve: Curves.easeOut,
                      );
                    }
                  },
                ),
              if (chat.plan != null) _PlanCard(plan: chat.plan!),
              Expanded(
                child: Stack(
                  children: [
                    _messages(context),
                    if (!_atBottom)
                      Positioned(
                        left: 0,
                        right: 0,
                        bottom: 12,
                        child: Center(
                          child: _JumpToLatestPill(
                            badge: unseenBadge(_unseen),
                            replying: chat.running,
                            onPressed: _jumpToLatest,
                          ),
                        ),
                      ),
                  ],
                ),
              ),
              if (reconnecting)
                const Padding(
                  padding: EdgeInsets.fromLTRB(12, 0, 12, 8),
                  child: _ReconnectBanner(),
                ),
              if (chat.needsReview)
                Padding(
                  padding: const EdgeInsets.fromLTRB(12, 0, 12, 8),
                  child: _NeedsReviewBanner(
                    onDismiss: chat.dismissNeedsReview,
                  ),
                ),
              if (chat.error != null)
                Padding(
                  padding: const EdgeInsets.fromLTRB(12, 0, 12, 8),
                  child: ErrorBanner(
                    chat.error!,
                    actionLabel: _actionLabel(chat.errorAction),
                    onRetry: chat.errorAction == ChatAction.none
                        ? null
                        : () => _onErrorAction(context),
                  ),
                ),
              if (chat.hitToolLimit)
                Padding(
                  padding: const EdgeInsets.fromLTRB(12, 0, 12, 8),
                  child: Card(
                    key: const Key('continue-limit-banner'),
                    child: Padding(
                      padding: const EdgeInsets.symmetric(
                          horizontal: 12, vertical: 8),
                      child: Row(
                        children: [
                          const Icon(Icons.pause_circle_outline, size: 18),
                          const SizedBox(width: 8),
                          const Expanded(
                            child: Text('Turn reached the tool step limit.'),
                          ),
                          FilledButton.tonal(
                            onPressed: chat.continueTurn,
                            child: const Text('Continue'),
                          ),
                        ],
                      ),
                    ),
                  ),
                ),
              _handoffsSection(context),
              _cardsSection(context),
              _approvalsSection(context),
              Composer(chat: chat, device: widget.device),
            ],
          ),
        );
      },
    );
  }

  Widget _handoffsSection(BuildContext context) {
    final visible =
        chat.handoffs.where((h) => h.isActive || h.isFailed).toList();
    if (visible.isEmpty) return const SizedBox.shrink();
    return Padding(
      padding: const EdgeInsets.fromLTRB(12, 0, 12, 6),
      child: Column(
        mainAxisSize: MainAxisSize.min,
        children: [
          for (final h in visible)
            Card(
              elevation: 0,
              color: Theme.of(context).colorScheme.surfaceContainerHigh,
              child: ListTile(
                dense: true,
                leading: Icon(
                  h.isFailed
                      ? Icons.error_outline
                      : Icons.sync_outlined,
                  size: 18,
                ),
                title: Text(
                  '${h.toBot.isNotEmpty ? h.toBot : 'Teammate'} · ${h.status}',
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                ),
                subtitle: h.goal.isNotEmpty
                    ? Text(h.goal, maxLines: 1, overflow: TextOverflow.ellipsis)
                    : null,
                trailing: Row(
                  mainAxisSize: MainAxisSize.min,
                  children: [
                    if (h.isFailed)
                      TextButton(
                        onPressed: () => chat.retryHandoff(h.id),
                        child: const Text('Retry'),
                      ),
                    if (h.isActive)
                      TextButton(
                        onPressed: () => chat.cancelHandoff(h.id),
                        child: const Text('Cancel'),
                      ),
                  ],
                ),
              ),
            ),
        ],
      ),
    );
  }

  Widget _cardsSection(BuildContext context) {
    final pending = chat.cards.where((c) => c.isPending).toList();
    if (pending.isEmpty) return const SizedBox.shrink();
    return Padding(
      padding: const EdgeInsets.fromLTRB(12, 0, 12, 8),
      child: Column(
        mainAxisSize: MainAxisSize.min,
        children: [
          for (final card in pending)
            _InlineChatCard(
              key: Key('chat-card-${card.id}'),
              card: card,
              busy: _busyCards.contains(card.id),
              onAnswer: (ans) async {
                final messenger = ScaffoldMessenger.of(context);
                setState(() => _busyCards.add(card.id));
                final err = await chat.answerCard(card.id, ans);
                if (mounted) {
                  setState(() => _busyCards.remove(card.id));
                  if (err != null) {
                    messenger.showSnackBar(SnackBar(content: Text(err)));
                  }
                }
              },
              onDecline: () async {
                final messenger = ScaffoldMessenger.of(context);
                setState(() => _busyCards.add(card.id));
                final err = await chat.declineCard(card.id);
                if (mounted) {
                  setState(() => _busyCards.remove(card.id));
                  if (err != null) {
                    messenger.showSnackBar(SnackBar(content: Text(err)));
                  }
                }
              },
              onSubmitSecret: (val) async {
                final messenger = ScaffoldMessenger.of(context);
                setState(() => _busyCards.add(card.id));
                final err = await chat.submitSecretCard(card.id, val);
                if (mounted) {
                  setState(() => _busyCards.remove(card.id));
                  if (err != null) {
                    messenger.showSnackBar(SnackBar(content: Text(err)));
                  }
                }
              },
            ),
        ],
      ),
    );
  }

  Widget _messages(BuildContext context) {
    if (chat.loading && chat.messages.isEmpty) {
      return const Center(child: CircularProgressIndicator());
    }
    final items = chat.messages.reversed.toList();
    final showStreaming = chat.streamingText.isNotEmpty;
    final showActivity =
        chat.running ||
        chat.needsReview ||
        !chat.activity.isEmpty ||
        !chat.currentMemory.isEmpty;
    final prefixCount = (showActivity ? 1 : 0) + (showStreaming ? 1 : 0);
    final totalCount =
        items.length + prefixCount + (chat.hasMoreMessages ? 1 : 0);
    return ListView.builder(
      controller: _scroll,
      reverse: true,
      padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 8),
      itemCount: totalCount,
      itemBuilder: (context, i) {
        if (showActivity && i == 0) {
          return ActivityPanel(chat: chat);
        }
        final streamIdx = showActivity ? 1 : 0;
        if (showStreaming && i == streamIdx) {
          return MessageBubble(
            message: ChatMessage(
              id: 'streaming',
              role: MessageRole.assistant,
              content: chat.streamingText,
              createdAt: '',
              bot: chat.streamingBot,
            ),
            app: widget.app,
            onCitationTap: _openCitation,
          );
        }
        final msgIdx = i - prefixCount;
        if (chat.hasMoreMessages && msgIdx == items.length) {
          return Padding(
            padding: const EdgeInsets.symmetric(vertical: 8),
            child: Center(
              child: chat.loadingMore
                  ? const SizedBox(
                      width: 20,
                      height: 20,
                      child: CircularProgressIndicator(strokeWidth: 2),
                    )
                  : OutlinedButton(
                      key: const Key('load-earlier-button'),
                      onPressed: chat.loadEarlierMessages,
                      child: const Text('Load earlier messages'),
                    ),
            ),
          );
        }
        final m = items[msgIdx];
        return MessageBubble(
          message: m,
          app: widget.app,
          pinned: chat.isPinned(m.id),
          onCitationTap: _openCitation,
          onPin: m.id.startsWith('local-') ? null : () => chat.togglePin(m),
          onBranch: m.id.startsWith('local-')
              ? null
              : () async {
                  final nav = Navigator.of(context);
                  final branched = await chat.branchFromMessage(m.id);
                  if (branched != null && mounted) {
                    nav.push(
                      MaterialPageRoute<void>(
                        builder: (_) => ChatScreen(
                          app: widget.app,
                          conversation: branched,
                          device: widget.device,
                        ),
                      ),
                    );
                  }
                },
          onAttachment: (a) => _download(
            a.filename,
            () => widget.app.client.attachmentBytes(a.id),
          ),
        );
      },
    );
  }
}

/// "Jump to latest" with an unseen count and a marker while a reply is still
/// coming in. The marker is static when the system asks for reduced motion.
class _JumpToLatestPill extends StatelessWidget {
  const _JumpToLatestPill({
    required this.badge,
    required this.replying,
    required this.onPressed,
  });

  final String? badge;
  final bool replying;
  final VoidCallback onPressed;

  @override
  Widget build(BuildContext context) {
    final reduced = MediaQuery.disableAnimationsOf(context);
    final label = badge == null
        ? 'Jump to latest'
        : 'Jump to latest \u00b7 $badge';
    return FilledButton.tonalIcon(
      key: const Key('jump-to-latest'),
      onPressed: onPressed,
      icon: const Icon(Icons.arrow_downward, size: 18),
      label: Row(
        mainAxisSize: MainAxisSize.min,
        children: [
          Text(label),
          if (replying) ...[
            const SizedBox(width: 8),
            if (reduced)
              const Icon(Icons.more_horiz, size: 16)
            else
              const SizedBox(
                width: 12,
                height: 12,
                child: CircularProgressIndicator(strokeWidth: 2),
              ),
          ],
        ],
      ),
    );
  }
}

class MessageBubble extends StatelessWidget {
  const MessageBubble({
    super.key,
    required this.message,
    required this.app,
    this.pinned = false,
    this.onPin,
    this.onBranch,
    this.onAttachment,
    this.onCitationTap,
  });

  final ChatMessage message;
  final AppState app;
  final bool pinned;
  final VoidCallback? onPin;
  final VoidCallback? onBranch;
  final void Function(AttachmentInfo)? onAttachment;
  final void Function(CitationHandle)? onCitationTap;

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    final mine = message.role == MessageRole.user;
    final bot = app.botById(message.speaker);
    final bubble = Container(
      constraints: BoxConstraints(
        maxWidth: MediaQuery.of(context).size.width * 0.82,
      ),
      padding: const EdgeInsets.symmetric(horizontal: 14, vertical: 10),
      decoration: BoxDecoration(
        color: mine ? scheme.primaryContainer : scheme.surfaceContainerHigh,
        borderRadius: BorderRadius.only(
          topLeft: const Radius.circular(18),
          topRight: const Radius.circular(18),
          bottomLeft: Radius.circular(mine ? 18 : 4),
          bottomRight: Radius.circular(mine ? 4 : 18),
        ),
      ),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          if (!mine && message.speaker != null)
            Padding(
              padding: const EdgeInsets.only(bottom: 4),
              child: Text(
                bot?.name ?? message.speaker!,
                style: Theme.of(context).textTheme.labelMedium
                    ?.copyWith(color: scheme.primary),
              ),
            ),
          if (message.content.isNotEmpty)
            mine
                ? SelectableText(message.content)
                : MarkdownText(message.content, onCitationTap: onCitationTap),
          for (final a in message.attachments)
            Padding(
              padding: const EdgeInsets.only(top: 6),
              child: ActionChip(
                avatar: Icon(
                  a.isImage ? Icons.image_outlined : Icons.attach_file,
                  size: 16,
                ),
                label: Text(a.filename, overflow: TextOverflow.ellipsis),
                onPressed: onAttachment == null ? null : () => onAttachment!(a),
              ),
            ),
          _BubbleFooter(
            message: message,
            pinned: pinned,
            onPin: onPin,
            onBranch: onBranch,
          ),
        ],
      ),
    );
    return Padding(
      padding: const EdgeInsets.symmetric(vertical: 4),
      child: Row(
        mainAxisAlignment: mine
            ? MainAxisAlignment.end
            : MainAxisAlignment.start,
        crossAxisAlignment: CrossAxisAlignment.end,
        children: [
          if (!mine) ...[
            SeraAvatar(
              label: bot?.name ?? message.speaker ?? 'S',
              emoji: bot?.avatar,
              app: app,
              id: bot?.id,
              version: bot?.avatarVersion,
              radius: 14,
            ),
            const SizedBox(width: 6),
          ],
          Flexible(child: bubble),
        ],
      ),
    );
  }
}

/// Send time and Copy / Pin / Branch actions under a message.
class _BubbleFooter extends StatelessWidget {
  const _BubbleFooter({
    required this.message,
    this.pinned = false,
    this.onPin,
    this.onBranch,
  });

  final ChatMessage message;
  final bool pinned;
  final VoidCallback? onPin;
  final VoidCallback? onBranch;

  @override
  Widget build(BuildContext context) {
    final time = shortTime(message.createdAt);
    final canCopy = message.content.isNotEmpty;
    if (time.isEmpty && !canCopy && onPin == null && onBranch == null) {
      return const SizedBox.shrink();
    }
    final muted = Theme.of(context).colorScheme.onSurfaceVariant;
    return Padding(
      padding: const EdgeInsets.only(top: 4),
      child: Row(
        mainAxisSize: MainAxisSize.min,
        children: [
          if (time.isNotEmpty)
            Text(
              time,
              key: const Key('bubble-time'),
              style: Theme.of(context).textTheme.labelSmall
                  ?.copyWith(color: muted),
            ),
          if (canCopy)
            IconButton(
              key: const Key('copy-message'),
              tooltip: 'Copy message',
              visualDensity: VisualDensity.compact,
              iconSize: 16,
              color: muted,
              icon: const Icon(Icons.copy),
              onPressed: () async {
                final messenger = ScaffoldMessenger.of(context);
                await Clipboard.setData(ClipboardData(text: message.content));
                messenger.showSnackBar(const SnackBar(content: Text('Copied')));
              },
            ),
          if (onPin != null)
            IconButton(
              tooltip: pinned ? 'Unpin' : 'Pin',
              visualDensity: VisualDensity.compact,
              iconSize: 16,
              color: pinned ? Theme.of(context).colorScheme.primary : muted,
              icon: Icon(pinned ? Icons.push_pin : Icons.push_pin_outlined),
              onPressed: onPin,
            ),
          if (onBranch != null)
            IconButton(
              tooltip: 'Branch chat',
              visualDensity: VisualDensity.compact,
              iconSize: 16,
              color: muted,
              icon: const Icon(Icons.call_split),
              onPressed: onBranch,
            ),
        ],
      ),
    );
  }
}

/// Live steps of the running turn. Open while a reply is in progress, and a
/// one-line summary ("5 steps, 12s") once it finishes.
class ActivityPanel extends StatelessWidget {
  const ActivityPanel({super.key, required this.chat});
  final ChatController chat;

  @override
  Widget build(BuildContext context) {
    final a = chat.activity;
    final memory = chat.currentMemory;
    final waiting = a.steps.where((s) => s.phase == StepPhase.waitingApproval);
    final elapsed = chat.progressElapsedSecs;
    final String title;
    if (chat.needsReview) {
      title = a.isEmpty
          ? 'Needs review'
          : 'Needs review \u00b7 ${a.summary}';
    } else if (chat.running) {
      if (elapsed != null) {
        title = a.isEmpty
            ? 'Thinking \u00b7 ${elapsed}s'
            : 'Thinking \u00b7 ${elapsed}s \u00b7 ${a.summary}';
      } else {
        title = a.isEmpty ? 'Working\u2026' : 'Working \u00b7 ${a.summary}';
      }
    } else {
      title = a.isEmpty ? 'Memories for the last reply' : a.summary;
    }
    final reduced = MediaQuery.disableAnimationsOf(context);
    final scheme = Theme.of(context).colorScheme;
    return Card(
      margin: const EdgeInsets.symmetric(vertical: 6),
      child: Semantics(
        liveRegion: chat.running,
        child: ExpansionTile(
          key: const Key('activity-panel'),
          leading: chat.needsReview
              ? Icon(Icons.warning_amber_rounded, color: scheme.tertiary)
              : chat.running
              ? SizedBox(
                  width: 18,
                  height: 18,
                  child: reduced
                      ? const Icon(Icons.more_horiz, size: 18)
                      : const CircularProgressIndicator(strokeWidth: 2),
                )
              : const Icon(Icons.checklist),
          title: Text(title),
          initiallyExpanded:
              chat.running || chat.needsReview || waiting.isNotEmpty,
          children: [
            for (final s in a.steps) _StepCard(chat: chat, step: s),
            if (!memory.isEmpty)
              Padding(
                padding: const EdgeInsets.fromLTRB(16, 4, 16, 12),
                child: TurnMemoryView(memory: memory),
              ),
          ],
        ),
      ),
    );
  }
}

class _StepCard extends StatelessWidget {
  const _StepCard({required this.chat, required this.step});
  final ChatController chat;
  final ActivityStep step;

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    final reduced = MediaQuery.disableAnimationsOf(context);
    final heading = step.heading;
    final subtitle = step.title != null && step.label != heading
        ? step.label
        : null;
    final status = switch (step.phase) {
      StepPhase.running => 'Running',
      StepPhase.progress => 'Still working',
      StepPhase.done => 'Done',
      StepPhase.failed => 'Failed',
      StepPhase.waitingApproval => 'Waiting for your approval',
    };
    final duration = step.durationMs == null
        ? null
        : formatDuration(step.durationMs!);
    final waiting = step.phase == StepPhase.waitingApproval;
    return Semantics(
      label: '$heading, $status',
      child: Padding(
        padding: EdgeInsets.fromLTRB(12, 4, 12, waiting ? 8 : 4),
        child: DecoratedBox(
          decoration: BoxDecoration(
            color: waiting
                ? scheme.tertiaryContainer
                : step.phase == StepPhase.failed
                ? scheme.errorContainer
                : null,
            borderRadius: BorderRadius.circular(12),
          ),
          child: Padding(
            padding: EdgeInsets.all(
              waiting || step.phase == StepPhase.failed ? 8 : 0,
            ),
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Row(
                  children: [
                    _statusMark(step.phase, reduced, scheme),
                    const SizedBox(width: 8),
                    Expanded(
                      child: Column(
                        crossAxisAlignment: CrossAxisAlignment.start,
                        children: [
                          Text(
                            heading,
                            style: Theme.of(context).textTheme.titleSmall,
                          ),
                          if (subtitle != null)
                            Text(
                              subtitle,
                              style: Theme.of(context).textTheme.bodySmall,
                            ),
                        ],
                      ),
                    ),
                    if (duration != null)
                      Text(
                        duration,
                        style: Theme.of(context).textTheme.labelSmall,
                      ),
                  ],
                ),
                if (waiting) ...[
                  const Padding(
                    padding: EdgeInsets.only(top: 6),
                    child: Text('Waiting for your approval'),
                  ),
                  if (step.approvalId != null)
                    Row(
                      children: [
                        TextButton(
                          onPressed: () => chat.decide(
                            step.approvalId!,
                            ApprovalDecision.deny,
                          ),
                          child: const Text('Deny'),
                        ),
                        FilledButton(
                          onPressed: () => chat.decide(
                            step.approvalId!,
                            ApprovalDecision.once,
                          ),
                          child: const Text('Approve'),
                        ),
                      ],
                    ),
                ],
                if (step.phase == StepPhase.failed && step.error != null)
                  Padding(
                    padding: const EdgeInsets.only(top: 4),
                    child: Text(
                      step.error!,
                      style: TextStyle(color: scheme.onErrorContainer),
                    ),
                  ),
                if (step.phase == StepPhase.failed) _stepAction(context),
                if (step.inputSummary != null ||
                    step.result != null ||
                    step.resultSummary != null)
                  ExpansionTile(
                    tilePadding: EdgeInsets.zero,
                    title: const Text('Details'),
                    children: [
                      if (step.inputSummary != null)
                        Align(
                          alignment: Alignment.centerLeft,
                          child: Text('Input\n${step.inputSummary}'),
                        ),
                      if (step.result != null)
                        _ResultBody(chat: chat, result: step.result!)
                      else if (step.resultSummary != null)
                        Align(
                          alignment: Alignment.centerLeft,
                          child: Text(step.resultSummary!),
                        ),
                    ],
                  ),
              ],
            ),
          ),
        ),
      ),
    );
  }

  Widget _statusMark(StepPhase phase, bool reduced, ColorScheme scheme) {
    if (stepSpins(phase)) {
      return SizedBox(
        width: 16,
        height: 16,
        child: reduced
            ? Icon(Icons.more_horiz, size: 16, color: scheme.primary)
            : CircularProgressIndicator(strokeWidth: 2, color: scheme.primary),
      );
    }
    final icon = switch (phase) {
      StepPhase.done => Icons.check_circle_outline,
      StepPhase.failed => Icons.error_outline,
      StepPhase.waitingApproval => Icons.gavel,
      StepPhase.running || StepPhase.progress => Icons.more_horiz,
    };
    final color = switch (phase) {
      StepPhase.done => scheme.primary,
      StepPhase.failed => scheme.error,
      StepPhase.waitingApproval => scheme.tertiary,
      StepPhase.running || StepPhase.progress => scheme.primary,
    };
    return Icon(icon, size: 16, color: color);
  }

  Widget _stepAction(BuildContext context) {
    final last = chat.messages
        .where((m) => m.role == MessageRole.user)
        .toList();
    final text = last.isEmpty ? null : last.last.content;
    return switch (step.action) {
      StepAction.retry => Align(
        alignment: Alignment.centerLeft,
        child: TextButton(
          onPressed: text == null || text.isEmpty || chat.running
              ? null
              : () => chat.send(text),
          child: const Text('Retry'),
        ),
      ),
      StepAction.keys => Align(
        alignment: Alignment.centerLeft,
        child: TextButton(
          onPressed: () => showDialog<void>(
            context: context,
            builder: (context) => AlertDialog(
              title: const Text('AI keys'),
              content: const Text(
                'Provider keys are saved in the Windows app, under AI keys.',
              ),
              actions: [
                TextButton(
                  onPressed: () => Navigator.pop(context),
                  child: const Text('OK'),
                ),
              ],
            ),
          ),
          child: const Text('AI keys'),
        ),
      ),
      StepAction.reconnect => Align(
        alignment: Alignment.centerLeft,
        child: TextButton(onPressed: chat.load, child: const Text('Reconnect')),
      ),
      StepAction.none => const SizedBox.shrink(),
    };
  }
}

class _ResultBody extends StatelessWidget {
  const _ResultBody({required this.chat, required this.result});
  final ChatController chat;
  final StepResult result;

  @override
  Widget build(BuildContext context) {
    final caption = [
      if (result.voice != null) result.voice!,
      if (result.model != null) result.model!,
    ].join(' · ');
    return Align(
      alignment: Alignment.centerLeft,
      child: switch (result.kind) {
        ResultKind.audio => Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            const Text('Audio'),
            if (caption.isNotEmpty) Text(caption),
            if (result.name != null) Text(result.name!),
            if (result.artifact != null)
              const Text('Saved in this chat. Open it from Files.'),
          ],
        ),
        ResultKind.image => _ImageResult(result: result),
        ResultKind.file => _FileResult(result: result),
        ResultKind.table => _table(context),
        ResultKind.link => _link(context),
        ResultKind.text => Text(result.text ?? ''),
      },
    );
  }

  Widget _table(BuildContext context) {
    return SingleChildScrollView(
      scrollDirection: Axis.horizontal,
      child: Table(
        border: TableBorder.all(
          color: Theme.of(context).colorScheme.outlineVariant,
        ),
        defaultColumnWidth: const IntrinsicColumnWidth(),
        children: [
          TableRow(
            children: [
              for (final column in result.columns)
                Padding(padding: const EdgeInsets.all(4), child: Text(column)),
            ],
          ),
          for (final row in result.rows)
            TableRow(
              children: [
                for (final cell in row)
                  Padding(padding: const EdgeInsets.all(4), child: Text(cell)),
              ],
            ),
        ],
      ),
    );
  }

  Widget _link(BuildContext context) {
    final url = result.url;
    if (url == null || !safeLinkUrl(url)) {
      return Text(result.text ?? '');
    }
    return SelectableText(result.title ?? url);
  }
}

class _ImageResult extends StatelessWidget {
  const _ImageResult({required this.result});
  final StepResult result;

  @override
  Widget build(BuildContext context) {
    final url = result.url;
    if (url != null && safeMediaUrl(url)) {
      return Image.network(
        url,
        height: 180,
        fit: BoxFit.contain,
        errorBuilder: (_, _, _) => const Text('Image'),
      );
    }
    if (result.artifact != null) {
      return Text(
        result.name ?? 'Image saved in this chat. Open it from Files.',
      );
    }
    return const Text('Image');
  }
}

class _FileResult extends StatelessWidget {
  const _FileResult({required this.result});
  final StepResult result;

  @override
  Widget build(BuildContext context) {
    final name = result.name ?? result.title ?? 'File';
    final size = result.size == null ? '' : ' · ${_bytesLabel(result.size!)}';
    return ListTile(
      contentPadding: EdgeInsets.zero,
      leading: const Icon(Icons.insert_drive_file_outlined),
      title: Text(name),
      subtitle: Text('${result.mime ?? 'File'}$size'),
    );
  }
}

String _bytesLabel(int bytes) {
  if (bytes < 1024) {
    return '$bytes B';
  }
  if (bytes < 1024 * 1024) {
    return '${(bytes / 1024).toStringAsFixed(1)} KB';
  }
  return '${(bytes / (1024 * 1024)).toStringAsFixed(1)} MB';
}

/// Text box with attach, microphone and send/stop.
class Composer extends StatefulWidget {
  const Composer({super.key, required this.chat, required this.device});
  final ChatController chat;
  final DeviceActions device;

  @override
  State<Composer> createState() => _ComposerState();
}

class _ComposerState extends State<Composer> {
  final _text = TextEditingController();
  bool _recording = false;
  bool _transcribing = false;
  Timer? _recTimer;
  int _recSecs = 0;
  RecordedAudio? _pendingAudio;
  String? _transcribeError;
  String _replyMode = 'text';
  int _seenSends = 0;
  bool _draftRestored = false;
  bool _limitToastShown = false;

  ChatController get chat => widget.chat;

  @override
  void initState() {
    super.initState();
    // A draft the controller already holds (a failed send, or a draft
    // restored from this device) belongs in the box from the start.
    if (chat.draft.isNotEmpty) {
      _text.text = chat.draft;
      _draftRestored = true;
    }
    _text.addListener(_onTextChanged);
    _loadReplyMode();
  }

  Future<void> _loadReplyMode() async {
    try {
      final rm = await chat.client.replyMode(chat.conversationId);
      if (mounted) {
        setState(() => _replyMode = rm.mode);
      }
    } catch (_) {
      // Optional on older servers / test stubs.
    }
  }

  @override
  void dispose() {
    _recTimer?.cancel();
    _text.removeListener(_onTextChanged);
    _text.dispose();
    super.dispose();
  }

  void _onTextChanged() {
    // The counter near the limit and the truncation toast live off the
    // text itself; the listener keeps them in step with every edit.
    if (_text.text.length >= maxMessageChars && !_limitToastShown) {
      _limitToastShown = true;
      ScaffoldMessenger.of(context).showSnackBar(
        const SnackBar(
          content: Text(
            'Message is at the 8,000 character limit. Shorten it or attach it as a file.',
          ),
        ),
      );
    } else if (_text.text.length < maxMessageChars) {
      _limitToastShown = false;
    }
  }

  Future<void> _send() async {
    final text = _text.text;
    chat.noteDraft(text);
    final ok = await chat.send(text);
    if (ok && mounted) {
      _text.clear();
      chat.noteDraft('');
    }
  }

  Future<void> _queue() async {
    final text = _text.text;
    final ok = await chat.queueSend(text);
    if (ok && mounted) {
      _text.clear();
      chat.noteDraft('');
    }
  }

  Future<void> _attach({required bool images}) async {
    try {
      final files = await widget.device.pickFiles(imagesOnly: images);
      for (final f in files) {
        await chat.addAttachment(f.name, f.bytes);
      }
    } catch (_) {
      // Picker cancelled or unavailable.
    }
  }

  void _attachMenu() {
    showModalBottomSheet<void>(
      context: context,
      showDragHandle: true,
      builder: (ctx) => SafeArea(
        child: Column(
          mainAxisSize: MainAxisSize.min,
          children: [
            ListTile(
              leading: const Icon(Icons.image_outlined),
              title: const Text('Photo'),
              onTap: () {
                Navigator.pop(ctx);
                _attach(images: true);
              },
            ),
            ListTile(
              leading: const Icon(Icons.attach_file),
              title: const Text('File'),
              subtitle: const Text(
                'PDF, Office, text, CSV or image, up to 25 MB',
              ),
              onTap: () {
                Navigator.pop(ctx);
                _attach(images: false);
              },
            ),
          ],
        ),
      ),
    );
  }

  Future<void> _toggleMic() async {
    final messenger = ScaffoldMessenger.of(context);
    if (!_recording) {
      final ok = await widget.device.startRecording();
      if (!ok) {
        messenger.showSnackBar(
          const SnackBar(
            content: Text('Allow microphone access to record a voice note.'),
          ),
        );
        return;
      }
      _recTimer?.cancel();
      setState(() {
        _recording = true;
        _recSecs = 0;
        _transcribeError = null;
      });
      _recTimer = Timer.periodic(const Duration(seconds: 1), (_) {
        if (mounted && _recording) {
          setState(() => _recSecs++);
        }
      });
      return;
    }
    _recTimer?.cancel();
    setState(() {
      _recording = false;
      _transcribing = true;
      _transcribeError = null;
    });
    final audio = await widget.device.stopRecording();
    if (audio != null) {
      _pendingAudio = audio;
      await _transcribePending(messenger);
    } else if (mounted) {
      setState(() => _transcribing = false);
    }
  }

  Future<void> _cancelRecording() async {
    _recTimer?.cancel();
    await widget.device.cancelRecording();
    if (mounted) {
      setState(() {
        _recording = false;
        _recSecs = 0;
      });
    }
  }

  Future<void> _transcribePending(ScaffoldMessengerState messenger) async {
    final audio = _pendingAudio;
    if (audio == null) return;
    setState(() {
      _transcribing = true;
      _transcribeError = null;
    });
    try {
      final text = await chat.client.transcribe(audio.name, audio.bytes);
      _pendingAudio = null;
      _transcribeError = null;
      if (text.trim().isNotEmpty) {
        final sep = _text.text.isEmpty ? '' : ' ';
        _text.text = '${_text.text}$sep${text.trim()}';
        _text.selection = TextSelection.collapsed(offset: _text.text.length);
        chat.noteDraft(_text.text);
      }
    } on ApiException catch (e) {
      _transcribeError = e.messageForUser();
      messenger.showSnackBar(SnackBar(content: Text(_transcribeError!)));
    } finally {
      if (mounted) {
        setState(() => _transcribing = false);
      }
    }
  }

  Future<void> _toggleReplyMode() async {
    final next = _replyMode == 'voice' ? 'text' : 'voice';
    try {
      final res = await chat.client.setReplyMode(chat.conversationId, next);
      if (mounted) {
        setState(() => _replyMode = res.mode);
      }
    } on ApiException catch (e) {
      if (mounted) {
        ScaffoldMessenger.of(context)
            .showSnackBar(SnackBar(content: Text(e.messageForUser())));
      }
    }
  }

  String _formatRecTime(int secs) {
    final m = secs ~/ 60;
    final s = (secs % 60).toString().padLeft(2, '0');
    return '$m:$s';
  }

  void _insertMention(String id) {
    final text = _text.text;
    final at = text.lastIndexOf('@');
    if (at < 0) {
      return;
    }
    final next = '${text.substring(0, at)}@$id ';
    _text.text = next;
    _text.selection = TextSelection.collapsed(offset: next.length);
    chat.noteDraft(next);
  }

  void _runSlash(String command) {
    // The slash token on the last line goes away; the rest stays.
    final text = _text.text;
    final lineStart = text.lastIndexOf('\n') + 1;
    final next = text.substring(0, lineStart);
    _text.text = next;
    _text.selection = TextSelection.collapsed(offset: next.length);
    chat.noteDraft(next);
    if (command == 'attach') {
      _attachMenu();
    } else if (command == 'stop') {
      chat.stop();
    }
  }

  @override
  Widget build(BuildContext context) {
    return ListenableBuilder(
      listenable: Listenable.merge([chat, _text]),
      builder: (context, _) {
        if (chat.acceptedSends != _seenSends) {
          final generation = chat.acceptedSends;
          if (generation > _seenSends) {
            WidgetsBinding.instance.addPostFrameCallback((_) {
              if (mounted &&
                  chat.acceptedSends == generation &&
                  _text.text.isNotEmpty) {
                _text.clear();
                chat.noteDraft('');
              }
            });
          }
          _seenSends = generation;
        }
        // A draft restored from this device lands in the box once the
        // controller has read it.
        if (chat.draftLoaded && !_draftRestored) {
          _draftRestored = true;
          if (_text.text.isEmpty && chat.draft.isNotEmpty) {
            WidgetsBinding.instance.addPostFrameCallback((_) {
              if (mounted && _text.text.isEmpty) {
                _text.text = chat.draft;
              }
            });
          }
        }
        final canSend =
            !chat.sending &&
            !chat.running &&
            !chat.uploading &&
            (_text.text.trim().isNotEmpty || chat.attachments.isNotEmpty);
        final canQueue =
            !chat.sending &&
            chat.running &&
            !chat.uploading &&
            chat.queued.length < maxQueuedMessages &&
            (_text.text.trim().isNotEmpty || chat.attachments.isNotEmpty);
        // The @ and / pickers, like the desktop: a trailing @token lists
        // bots, a line-leading /token lists commands. The slash picker
        // wins when both triggers are present.
        final mentionQ = mentionQuery(_text.text);
        final slashQ = mentionQ == null ? slashQuery(_text.text) : null;
        final mentionBots = mentionQ == null
            ? const <BotSummary>[]
            : chat.app.bots
                  .where(
                    (b) =>
                        b.enabled &&
                        (mentionQ.isEmpty ||
                            b.id.toLowerCase().contains(
                              mentionQ.toLowerCase(),
                            ) ||
                            (b.displayName ?? '').toLowerCase().contains(
                              mentionQ.toLowerCase(),
                            )),
                  )
                  .take(5)
                  .toList();
        final slashActions = slashQ == null
            ? const <MobileSlashAction>[]
            : mobileSlashMatches(slashQ);
        return SafeArea(
          top: false,
          child: Padding(
            padding: const EdgeInsets.fromLTRB(8, 4, 8, 8),
            child: Column(
              mainAxisSize: MainAxisSize.min,
              children: [
                if (chat.queued.isNotEmpty)
                  Align(
                    alignment: Alignment.centerLeft,
                    child: Wrap(
                      spacing: 6,
                      children: [
                        for (var i = 0; i < chat.queued.length; i++)
                          InputChip(
                            label: Text(
                              chat.queued[i].text,
                              overflow: TextOverflow.ellipsis,
                            ),
                            avatar: chat.queued[i].attachmentIds.isNotEmpty
                                ? const Icon(Icons.attach_file, size: 16)
                                : null,
                            onDeleted: () => chat.removeQueued(i),
                          ),
                      ],
                    ),
                  ),
                if (mentionQ != null && mentionBots.isNotEmpty)
                  Card(
                    margin: const EdgeInsets.only(bottom: 4),
                    child: Column(
                      mainAxisSize: MainAxisSize.min,
                      children: [
                        for (final b in mentionBots)
                          ListTile(
                            dense: true,
                            title: Text(b.displayName ?? b.id),
                            subtitle: Text('@${b.id}'),
                            onTap: () => _insertMention(b.id),
                          ),
                      ],
                    ),
                  ),
                if (slashQ != null && slashActions.isNotEmpty)
                  Card(
                    margin: const EdgeInsets.only(bottom: 4),
                    child: Column(
                      mainAxisSize: MainAxisSize.min,
                      children: [
                        for (final a in slashActions)
                          ListTile(
                            dense: true,
                            title: Text('/${a.command}'),
                            subtitle: Text(a.description),
                            onTap: () => _runSlash(a.command),
                          ),
                      ],
                    ),
                  ),
                if (chat.attachments.isNotEmpty || chat.uploading)
                  Align(
                    alignment: Alignment.centerLeft,
                    child: Wrap(
                      spacing: 6,
                      children: [
                        for (final a in chat.attachments)
                          InputChip(
                            label: Text(
                              a.filename,
                              overflow: TextOverflow.ellipsis,
                            ),
                            onDeleted: () => chat.removeAttachment(a),
                          ),
                        if (chat.uploading)
                          const Chip(label: Text('Uploading\u2026')),
                      ],
                    ),
                  ),
                if (_pendingAudio != null && _transcribeError != null)
                  Padding(
                    padding: const EdgeInsets.only(bottom: 6),
                    child: Row(
                      children: [
                        const Icon(Icons.mic_off, size: 16),
                        const SizedBox(width: 6),
                        Expanded(
                          child: Text(
                            _transcribeError!,
                            maxLines: 1,
                            overflow: TextOverflow.ellipsis,
                            style: Theme.of(context).textTheme.bodySmall,
                          ),
                        ),
                        TextButton(
                          key: const Key('retry-transcribe-button'),
                          onPressed: _transcribing
                              ? null
                              : () => _transcribePending(
                                    ScaffoldMessenger.of(context),
                                  ),
                          child: const Text('Retry'),
                        ),
                        IconButton(
                          tooltip: 'Discard recording',
                          iconSize: 18,
                          onPressed: () => setState(() {
                            _pendingAudio = null;
                            _transcribeError = null;
                          }),
                          icon: const Icon(Icons.close),
                        ),
                      ],
                    ),
                  ),
                Row(
                  crossAxisAlignment: CrossAxisAlignment.end,
                  children: [
                    IconButton(
                      key: const Key('attach-button'),
                      tooltip: 'Attach',
                      onPressed: chat.canAddAttachment ? _attachMenu : null,
                      icon: const Icon(Icons.add_circle_outline),
                    ),
                    Expanded(
                      child: TextField(
                        key: const Key('composer-field'),
                        controller: _text,
                        minLines: 1,
                        maxLines: 6,
                        maxLength: maxMessageChars,
                        textInputAction: TextInputAction.send,
                        onSubmitted: (_) => _send(),
                        textCapitalization: TextCapitalization.sentences,
                        decoration: InputDecoration(
                          hintText: _recording
                              ? 'Recording ${_formatRecTime(_recSecs)}…'
                              : 'Message',
                          counterText:
                              _text.text.length >= maxMessageChars - 800
                              ? '${_text.text.length} / $maxMessageChars'
                              : '',
                          isDense: true,
                          filled: true,
                        ),
                        onChanged: chat.noteDraft,
                      ),
                    ),
                    if (_recording)
                      IconButton(
                        key: const Key('cancel-recording-button'),
                        tooltip: 'Cancel recording',
                        onPressed: _cancelRecording,
                        icon: const Icon(Icons.close),
                      ),
                    IconButton(
                      key: const Key('reply-mode-button'),
                      tooltip: _replyMode == 'voice'
                          ? 'Voice replies on'
                          : 'Text replies',
                      onPressed: _toggleReplyMode,
                      color: _replyMode == 'voice'
                          ? Theme.of(context).colorScheme.primary
                          : null,
                      icon: Icon(
                        _replyMode == 'voice'
                            ? Icons.record_voice_over
                            : Icons.record_voice_over_outlined,
                      ),
                    ),
                    IconButton(
                      key: const Key('mic-button'),
                      tooltip: _recording
                          ? 'Stop and transcribe'
                          : 'Voice note',
                      onPressed: _transcribing ? null : _toggleMic,
                      color: _recording
                          ? Theme.of(context).colorScheme.error
                          : null,
                      icon: _transcribing
                          ? const SizedBox(
                              width: 20,
                              height: 20,
                              child: CircularProgressIndicator(strokeWidth: 2),
                            )
                          : Icon(
                              _recording ? Icons.stop_circle : Icons.mic_none,
                            ),
                    ),
                    chat.running
                        ? Row(
                            mainAxisSize: MainAxisSize.min,
                            children: [
                              IconButton(
                                key: const Key('queue-button'),
                                tooltip: 'Queue for when the reply is done',
                                onPressed: canQueue ? _queue : null,
                                icon: const Icon(Icons.playlist_add),
                              ),
                              IconButton.filledTonal(
                                key: const Key('stop-button'),
                                tooltip: 'Stop',
                                onPressed: chat.stop,
                                icon: const Icon(Icons.stop),
                              ),
                            ],
                          )
                        : IconButton.filled(
                            key: const Key('send-button'),
                            tooltip: 'Send',
                            onPressed: canSend ? _send : null,
                            icon: const Icon(Icons.arrow_upward),
                          ),
                  ],
                ),
              ],
            ),
          ),
        );
      },
    );
  }
}

/// Model picker. Server refusals (for example a provider without data-egress
/// approval) are shown with the server's own text.
class ModelSheet extends StatefulWidget {
  const ModelSheet({super.key, required this.chat});
  final ChatController chat;

  @override
  State<ModelSheet> createState() => _ModelSheetState();
}

class _ModelSheetState extends State<ModelSheet> {
  String? _error;
  bool _busy = false;
  String? _thinkingLevel;

  Future<void> _pick(Selection s) async {
    setState(() {
      _busy = true;
      _error = null;
    });
    final err = await widget.chat.selectModel(s);
    if (!mounted) {
      return;
    }
    if (err == null) {
      Navigator.of(context).pop();
    } else {
      setState(() {
        _error = err;
        _busy = false;
      });
    }
  }

  Future<void> _pickThinking(String? level) async {
    setState(() {
      _busy = true;
      _error = null;
    });
    try {
      final saved = await widget.chat.client.setThinking(
        widget.chat.conversationId,
        level,
      );
      if (mounted) {
        setState(() {
          _thinkingLevel = saved ?? level;
          _busy = false;
        });
      }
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
    final cat = widget.chat.catalog;
    if (cat == null) {
      return Padding(
        padding: const EdgeInsets.all(24),
        child: widget.chat.error != null
            ? ErrorBanner(widget.chat.error!)
            : const Center(child: CircularProgressIndicator()),
      );
    }
    final current = cat.selection;
    return SafeArea(
      child: ListView(
        shrinkWrap: true,
        children: [
          if (_error != null)
            Padding(
              padding: const EdgeInsets.all(12),
              child: ErrorBanner(_error!),
            ),
          Padding(
            padding: const EdgeInsets.fromLTRB(16, 12, 16, 8),
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Text(
                  'Thinking level',
                  style: Theme.of(context).textTheme.labelLarge,
                ),
                const SizedBox(height: 6),
                Wrap(
                  spacing: 6,
                  children: [
                    for (final opt in const [
                      (null, 'Default'),
                      ('off', 'Off'),
                      ('low', 'Low'),
                      ('medium', 'Medium'),
                      ('high', 'High'),
                    ])
                      ChoiceChip(
                        label: Text(opt.$2),
                        selected: _thinkingLevel == opt.$1,
                        onSelected: _busy ? null : (_) => _pickThinking(opt.$1),
                      ),
                  ],
                ),
              ],
            ),
          ),
          const Divider(height: 1),
          ListTile(
            leading: Icon(
              current.isAuto
                  ? Icons.radio_button_checked
                  : Icons.radio_button_off,
            ),
            title: const Text('Auto'),
            subtitle: const Text('The server chooses per turn'),
            onTap: _busy ? null : () => _pick(Selection.auto()),
          ),
          for (final p in cat.providers)
            ExpansionTile(
              title: Text(p.id),
              subtitle: p.dataEgressApproved
                  ? null
                  : const Text('Needs data-egress approval'),
              initiallyExpanded: p.id == current.provider,
              children: [
                for (final m in p.models)
                  ListTile(
                    dense: true,
                    leading: Icon(
                      p.id == current.provider && m == current.model
                          ? Icons.radio_button_checked
                          : Icons.radio_button_off,
                    ),
                    title: Text(m),
                    onTap: _busy
                        ? null
                        : () => _pick(Selection(provider: p.id, model: m)),
                  ),
              ],
            ),
        ],
      ),
    );
  }
}

class FilesSheet extends StatelessWidget {
  const FilesSheet({
    super.key,
    required this.entries,
    required this.onOpen,
    this.onPreview,
  });
  final List<LibraryEntry> entries;
  final void Function(LibraryEntry) onOpen;

  /// 0.28.0: opens the server-rendered preview for pdf/pptx/xlsx/docx/md.
  final void Function(LibraryEntry)? onPreview;

  @override
  Widget build(BuildContext context) {
    if (entries.isEmpty) {
      return const Padding(
        padding: EdgeInsets.all(32),
        child: Center(child: Text('No files produced in this chat yet.')),
      );
    }
    return SafeArea(
      child: ListView(
        shrinkWrap: true,
        children: [
          for (final e in entries)
            ListTile(
              leading: const Icon(Icons.insert_drive_file_outlined),
              title: Text(
                e.label,
                maxLines: 1,
                overflow: TextOverflow.ellipsis,
              ),
              subtitle: Text(shortTime(e.createdAt)),
              trailing: Row(
                mainAxisSize: MainAxisSize.min,
                children: [
                  // Preview only for the formats the server can render.
                  if (onPreview != null && previewKindForName(e.label) != null)
                    IconButton(
                      tooltip: 'Preview',
                      icon: const Icon(Icons.visibility_outlined),
                      onPressed: () => onPreview!(e),
                    ),
                  IconButton(
                    tooltip: 'Open / share',
                    icon: const Icon(Icons.share_outlined),
                    onPressed: () => onOpen(e),
                  ),
                ],
              ),
              onTap: () => onOpen(e),
            ),
        ],
      ),
    );
  }
}

/// Verifiable source quote behind a `[cite:<doc_id>:<chunk_idx>]` handle
/// (`GET /v1/documents/{id}/chunks/{idx}`, 0.75.4): the chunk text with its
/// preceding/following context, the page number, the document title and a
/// truncated SHA-256 fingerprint of the source document.
class CitationSheet extends StatefulWidget {
  const CitationSheet({
    super.key,
    required this.client,
    required this.handle,
  });

  final ApiClient client;
  final CitationHandle handle;

  @override
  State<CitationSheet> createState() => _CitationSheetState();
}

class _CitationSheetState extends State<CitationSheet> {
  bool _loading = true;
  String? _error;
  ChunkContext? _chunk;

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
      final chunk = await widget.client.documentChunk(
        widget.handle.documentId,
        widget.handle.chunkIdx,
      );
      if (!mounted) {
        return;
      }
      setState(() {
        _chunk = chunk;
        _error = chunk == null
            ? 'This source chunk was not found on the server.'
            : null;
        _loading = false;
      });
    } on ApiException catch (e) {
      if (!mounted) {
        return;
      }
      setState(() {
        _error = e.messageForUser();
        _loading = false;
      });
    }
  }

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final scheme = theme.colorScheme;
    final chunk = _chunk;
    return SafeArea(
      child: Padding(
        padding: const EdgeInsets.fromLTRB(16, 4, 16, 16),
        child: ListView(
          shrinkWrap: true,
          children: [
            Text('Source citation', style: theme.textTheme.titleMedium),
            const SizedBox(height: 12),
            if (_loading)
              const Padding(
                padding: EdgeInsets.symmetric(vertical: 24),
                child: Center(child: CircularProgressIndicator()),
              )
            else if (_error != null)
              ErrorBanner(_error!, onRetry: _load)
            else if (chunk != null) ...[
              Text(chunk.documentTitle, style: theme.textTheme.titleSmall),
              const SizedBox(height: 4),
              Text(
                [
                  if (chunk.page > 0) 'Page ${chunk.page}',
                  'Chunk ${chunk.chunkIdx + 1} of ${chunk.totalChunks}',
                ].join(' \u00b7 '),
                style: theme.textTheme.bodySmall?.copyWith(
                  color: scheme.onSurfaceVariant,
                ),
              ),
              const SizedBox(height: 12),
              Container(
                width: double.infinity,
                padding: const EdgeInsets.all(12),
                decoration: BoxDecoration(
                  color: scheme.surfaceContainerHighest,
                  borderRadius: BorderRadius.circular(10),
                  border: Border(
                    left: BorderSide(color: scheme.primary, width: 3),
                  ),
                ),
                child: SelectableText(
                  chunk.text,
                  style: theme.textTheme.bodyMedium,
                ),
              ),
              if (chunk.precedingText.isNotEmpty) ...[
                const SizedBox(height: 12),
                Text(
                  'Preceding context',
                  style: theme.textTheme.labelMedium,
                ),
                const SizedBox(height: 4),
                Text(
                  chunk.precedingText,
                  style: theme.textTheme.bodySmall?.copyWith(
                    color: scheme.onSurfaceVariant,
                  ),
                ),
              ],
              if (chunk.followingText.isNotEmpty) ...[
                const SizedBox(height: 12),
                Text(
                  'Following context',
                  style: theme.textTheme.labelMedium,
                ),
                const SizedBox(height: 4),
                Text(
                  chunk.followingText,
                  style: theme.textTheme.bodySmall?.copyWith(
                    color: scheme.onSurfaceVariant,
                  ),
                ),
              ],
              const SizedBox(height: 12),
              _CitationMetaRow(label: 'Document', value: chunk.documentId),
              _CitationMetaRow(
                label: 'SHA-256',
                value: chunk.documentSha256.isEmpty
                    ? 'Not recorded'
                    : _truncatedSha256(chunk.documentSha256),
              ),
            ],
          ],
        ),
      ),
    );
  }
}

/// One label/value line in the citation sheet.
class _CitationMetaRow extends StatelessWidget {
  const _CitationMetaRow({required this.label, required this.value});

  final String label;
  final String value;

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    return Padding(
      padding: const EdgeInsets.symmetric(vertical: 2),
      child: Row(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          SizedBox(
            width: 72,
            child: Text(label, style: theme.textTheme.bodySmall),
          ),
          Expanded(
            child: Text(
              value,
              style: theme.textTheme.bodySmall,
              overflow: TextOverflow.ellipsis,
            ),
          ),
        ],
      ),
    );
  }
}

/// The first 16 hex characters of a SHA-256 followed by an ellipsis: enough
/// to recognize the source fingerprint without filling the sheet.
String _truncatedSha256(String hash) {
  final h = hash.trim();
  if (h.isEmpty || h.length <= 20) {
    return h;
  }
  return '${h.substring(0, 16)}…';
}

class _PlanCard extends StatelessWidget {
  const _PlanCard({required this.plan});
  final ChatPlan plan;

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    return Semantics(
      label: '${plan.goal}. ${plan.progress}',
      child: Padding(
        padding: const EdgeInsets.fromLTRB(12, 8, 12, 0),
        child: Material(
          color: scheme.surfaceContainerHigh,
          borderRadius: BorderRadius.circular(12),
          child: ExpansionTile(
            title: Text(
              plan.goal,
              maxLines: 1,
              overflow: TextOverflow.ellipsis,
            ),
            subtitle: Text(plan.progress),
            children: [
              for (final item in plan.items)
                ListTile(
                  dense: true,
                  leading: Icon(
                    item.status == 'done'
                        ? Icons.check_circle_outline
                        : item.status == 'doing'
                        ? Icons.radio_button_checked
                        : Icons.radio_button_unchecked,
                    size: 18,
                  ),
                  title: Text(item.text),
                ),
            ],
          ),
        ),
      ),
    );
  }
}

class _ReconnectBanner extends StatelessWidget {
  const _ReconnectBanner();

  @override
  Widget build(BuildContext context) {
    final reduced = MediaQuery.disableAnimationsOf(context);
    final scheme = Theme.of(context).colorScheme;
    return Semantics(
      liveRegion: true,
      label: 'Reconnecting to live updates',
      child: Material(
        color: scheme.tertiaryContainer,
        borderRadius: BorderRadius.circular(12),
        child: Padding(
          padding: const EdgeInsets.all(12),
          child: Row(
            children: [
              if (reduced)
                Icon(Icons.sync, color: scheme.onTertiaryContainer)
              else
                SizedBox(
                  width: 16,
                  height: 16,
                  child: CircularProgressIndicator(
                    strokeWidth: 2,
                    color: scheme.onTertiaryContainer,
                  ),
                ),
              const SizedBox(width: 8),
              Expanded(
                child: Text(
                  'Reconnecting to live updates…',
                  style: TextStyle(color: scheme.onTertiaryContainer),
                ),
              ),
            ],
          ),
        ),
      ),
    );
  }
}

/// Amber warning banner for tasks parked in `needs_review` (0.74.10): an
/// outbound effect may already have happened, so there is no spinner and no
/// automatic retry — only a prompt to check the result and dismiss once
/// reviewed.
class _NeedsReviewBanner extends StatelessWidget {
  const _NeedsReviewBanner({required this.onDismiss});

  final VoidCallback onDismiss;

  @override
  Widget build(BuildContext context) {
    final isDark = Theme.of(context).brightness == Brightness.dark;
    final bg = isDark ? const Color(0xFF3E2D0C) : const Color(0xFFFEF3C7);
    final border = isDark ? const Color(0xFFD97706) : const Color(0xFFF59E0B);
    final fg = isDark ? const Color(0xFFFDE68A) : const Color(0xFF78350F);
    return Semantics(
      liveRegion: true,
      label:
          'Needs review. Something may have happened — check the result before trying again.',
      child: Material(
        key: const Key('needs-review-banner'),
        color: bg,
        shape: RoundedRectangleBorder(
          borderRadius: BorderRadius.circular(12),
          side: BorderSide(color: border),
        ),
        child: Padding(
          padding: const EdgeInsets.fromLTRB(12, 10, 12, 10),
          child: Row(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              Padding(
                padding: const EdgeInsets.only(top: 2),
                child: Icon(Icons.warning_amber_rounded, color: fg),
              ),
              const SizedBox(width: 10),
              Expanded(
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    Text(
                      'Needs your review',
                      style: Theme.of(context).textTheme.titleSmall?.copyWith(
                        color: fg,
                        fontWeight: FontWeight.w700,
                      ),
                    ),
                    const SizedBox(height: 2),
                    Text(
                      'Something may have happened — check the result before trying again.',
                      style: Theme.of(
                        context,
                      ).textTheme.bodySmall?.copyWith(color: fg),
                    ),
                    const SizedBox(height: 6),
                    Align(
                      alignment: Alignment.centerRight,
                      child: OutlinedButton(
                        key: const Key('needs-review-dismiss'),
                        style: OutlinedButton.styleFrom(
                          foregroundColor: fg,
                          side: BorderSide(color: border),
                          visualDensity: VisualDensity.compact,
                        ),
                        onPressed: onDismiss,
                        child: const Text('Dismiss / Reviewed'),
                      ),
                    ),
                  ],
                ),
              ),
            ],
          ),
        ),
      ),
    );
  }
}

class _InlineApprovalCard extends StatelessWidget {
  const _InlineApprovalCard({
    required this.item,
    required this.busy,
    required this.onDecide,
  });

  final ApprovalItem item;
  final bool busy;
  final ValueChanged<ApprovalDecision> onDecide;

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    final exp = shortTime(item.expiresAt);
    final parts = splitApprovalSummary(item.summary, headline: item.headline);
    final cleanTier = approvalTier(item);
    final (String riskLabel, Color riskBg, Color riskFg) = cleanTier == 'critical'
        ? ('Critical', scheme.errorContainer, scheme.onErrorContainer)
        : cleanTier == 'elevated'
            ? ('Elevated', scheme.tertiaryContainer, scheme.onTertiaryContainer)
            : (
                'Standard',
                scheme.surfaceContainerHighest,
                scheme.onSurfaceVariant,
              );
    return Card(
      key: Key('inline-approval-${item.id}'),
      margin: const EdgeInsets.only(bottom: 6),
      color: scheme.tertiaryContainer.withValues(alpha: 0.45),
      shape: RoundedRectangleBorder(
        borderRadius: BorderRadius.circular(14),
        side: BorderSide(color: scheme.tertiary.withValues(alpha: 0.4)),
      ),
      child: Padding(
        padding: const EdgeInsets.all(12),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Row(
              mainAxisAlignment: MainAxisAlignment.spaceBetween,
              children: [
                Flexible(
                  child: Row(
                    mainAxisSize: MainAxisSize.min,
                    children: [
                      Flexible(
                        child: Container(
                          padding: const EdgeInsets.symmetric(
                            horizontal: 8,
                            vertical: 3,
                          ),
                          decoration: BoxDecoration(
                            color: scheme.tertiary,
                            borderRadius: BorderRadius.circular(8),
                          ),
                          child: Row(
                            mainAxisSize: MainAxisSize.min,
                            children: [
                              Icon(
                                Icons.gavel_rounded,
                                size: 13,
                                color: scheme.onTertiary,
                              ),
                              const SizedBox(width: 4),
                              Flexible(
                                child: Text(
                                  approvalToolLabel(item.tool),
                                  maxLines: 1,
                                  overflow: TextOverflow.ellipsis,
                                  style: Theme.of(context)
                                      .textTheme
                                      .labelSmall
                                      ?.copyWith(
                                        color: scheme.onTertiary,
                                        fontWeight: FontWeight.w700,
                                      ),
                                ),
                              ),
                            ],
                          ),
                        ),
                      ),
                      const SizedBox(width: 6),
                      Container(
                        key: Key('inline-risk-pill-${item.id}'),
                        padding: const EdgeInsets.symmetric(
                          horizontal: 7,
                          vertical: 3,
                        ),
                        decoration: BoxDecoration(
                          color: riskBg,
                          borderRadius: BorderRadius.circular(8),
                        ),
                        child: Text(
                          riskLabel,
                          style:
                              Theme.of(context).textTheme.labelSmall?.copyWith(
                                    color: riskFg,
                                    fontWeight: FontWeight.w700,
                                  ),
                        ),
                      ),
                    ],
                  ),
                ),
                if (exp.isNotEmpty) ...[
                  const SizedBox(width: 6),
                  Text(
                    'Expires $exp',
                    style: Theme.of(context).textTheme.labelSmall
                        ?.copyWith(color: scheme.onSurfaceVariant),
                  ),
                ],
              ],
            ),
            const SizedBox(height: 8),
            Text(parts.headline, style: Theme.of(context).textTheme.bodyMedium),
            if (item.tool == pcActTool) PcActionDetails(item),
            if (parts.payload != null) ...[
              const SizedBox(height: 4),
              ExpansionTile(
                tilePadding: EdgeInsets.zero,
                childrenPadding: const EdgeInsets.only(bottom: 4),
                dense: true,
                title: Text(
                  'Technical details',
                  style: Theme.of(context).textTheme.labelMedium?.copyWith(
                    color: scheme.onSurfaceVariant,
                  ),
                ),
                children: [
                  Align(
                    alignment: Alignment.centerLeft,
                    child: SelectableText(
                      parts.payload!,
                      style: Theme.of(context).textTheme.bodySmall?.copyWith(
                        fontFamily: 'monospace',
                      ),
                    ),
                  ),
                ],
              ),
            ],
            if (item.destination != null) ...[
              const SizedBox(height: 4),
              Row(
                children: [
                  Icon(
                    Icons.arrow_outward_rounded,
                    size: 14,
                    color: scheme.onSurfaceVariant,
                  ),
                  const SizedBox(width: 4),
                  Expanded(
                    child: Text(
                      item.destination!,
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: Theme.of(context).textTheme.bodySmall
                          ?.copyWith(color: scheme.onSurfaceVariant),
                    ),
                  ),
                ],
              ),
            ],
            const SizedBox(height: 10),
            Wrap(
              spacing: 8,
              runSpacing: 6,
              children: [
                FilledButton.tonalIcon(
                  onPressed: busy
                      ? null
                      : () => onDecide(ApprovalDecision.once),
                  icon: const Icon(Icons.check_rounded, size: 16),
                  label: const Text('Approve'),
                ),
                if (offersAlwaysAllow(item))
                  OutlinedButton(
                    onPressed: busy
                        ? null
                        : () => onDecide(ApprovalDecision.always),
                    child: const Text('Always'),
                  ),
                TextButton(
                  onPressed: busy
                      ? null
                      : () => onDecide(ApprovalDecision.deny),
                  child: const Text('Deny'),
                ),
              ],
            ),
          ],
        ),
      ),
    );
  }
}

class _OtherApprovalsBanner extends StatelessWidget {
  const _OtherApprovalsBanner({
    required this.approvals,
    required this.expanded,
    required this.busyIds,
    required this.onToggle,
    required this.onDecide,
  });

  final List<ApprovalItem> approvals;
  final bool expanded;
  final Set<String> busyIds;
  final VoidCallback onToggle;
  final void Function(ApprovalItem, ApprovalDecision) onDecide;

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    final count = approvals.length;
    return Column(
      mainAxisSize: MainAxisSize.min,
      children: [
        InkWell(
          key: const Key('other-approvals-banner'),
          borderRadius: BorderRadius.circular(12),
          onTap: onToggle,
          child: Container(
            padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 8),
            decoration: BoxDecoration(
              color: scheme.secondaryContainer.withValues(alpha: 0.7),
              borderRadius: BorderRadius.circular(12),
            ),
            child: Row(
              children: [
                Icon(
                  Icons.gavel_rounded,
                  size: 16,
                  color: scheme.onSecondaryContainer,
                ),
                const SizedBox(width: 8),
                Expanded(
                  child: Text(
                    count == 1
                        ? '1 pending approval waiting'
                        : '$count pending approvals waiting',
                    style: Theme.of(context).textTheme.labelMedium?.copyWith(
                      color: scheme.onSecondaryContainer,
                      fontWeight: FontWeight.w600,
                    ),
                  ),
                ),
                Icon(
                  expanded ? Icons.expand_less : Icons.expand_more,
                  size: 18,
                  color: scheme.onSecondaryContainer,
                ),
              ],
            ),
          ),
        ),
        if (expanded) ...[
          const SizedBox(height: 6),
          for (final a in approvals)
            _InlineApprovalCard(
              item: a,
              busy: busyIds.contains(a.id),
              onDecide: (d) => onDecide(a, d),
            ),
        ],
      ],
    );
  }
}

class _ContextMeterPill extends StatelessWidget {
  const _ContextMeterPill({required this.ctx});
  final TurnContext ctx;

  @override
  Widget build(BuildContext context) {
    final pct = ctx.percent ?? 0;
    final scheme = Theme.of(context).colorScheme;
    final color = pct >= 100
        ? scheme.error
        : (pct >= 80 ? scheme.tertiary : scheme.primary);
    return Chip(
      key: const Key('context-meter-pill'),
      visualDensity: VisualDensity.compact,
      avatar: Icon(Icons.memory_outlined, size: 14, color: color),
      label: Text(
        '$pct% ctx',
        style: Theme.of(context).textTheme.labelSmall?.copyWith(color: color),
      ),
    );
  }
}

class _PinnedStrip extends StatelessWidget {
  const _PinnedStrip({
    required this.pins,
    required this.expanded,
    required this.onToggle,
    required this.onJump,
    required this.onUnpin,
  });

  final List<ChatMessage> pins;
  final bool expanded;
  final VoidCallback onToggle;
  final void Function(ChatMessage) onJump;
  final void Function(ChatMessage) onUnpin;

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    return Container(
      key: const Key('pinned-strip'),
      margin: const EdgeInsets.fromLTRB(12, 4, 12, 4),
      decoration: BoxDecoration(
        color: scheme.surfaceContainerHigh,
        borderRadius: BorderRadius.circular(12),
      ),
      child: Column(
        mainAxisSize: MainAxisSize.min,
        children: [
          InkWell(
            onTap: onToggle,
            borderRadius: BorderRadius.circular(12),
            child: Padding(
              padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 8),
              child: Row(
                children: [
                  Icon(Icons.push_pin, size: 16, color: scheme.primary),
                  const SizedBox(width: 8),
                  Expanded(
                    child: Text(
                      '${pins.length} pinned',
                      style: Theme.of(context).textTheme.labelMedium,
                    ),
                  ),
                  Icon(
                    expanded ? Icons.expand_less : Icons.expand_more,
                    size: 18,
                  ),
                ],
              ),
            ),
          ),
          if (expanded)
            for (final p in pins)
              ListTile(
                dense: true,
                title: Text(
                  p.content,
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                ),
                onTap: () => onJump(p),
                trailing: IconButton(
                  tooltip: 'Unpin',
                  icon: const Icon(Icons.close, size: 16),
                  onPressed: () => onUnpin(p),
                ),
              ),
        ],
      ),
    );
  }
}

class _InlineChatCard extends StatefulWidget {
  const _InlineChatCard({
    super.key,
    required this.card,
    required this.busy,
    required this.onAnswer,
    required this.onDecline,
    required this.onSubmitSecret,
  });

  final ChatCard card;
  final bool busy;
  final Future<void> Function(String) onAnswer;
  final Future<void> Function() onDecline;
  final Future<void> Function(String) onSubmitSecret;

  @override
  State<_InlineChatCard> createState() => _InlineChatCardState();
}

class _InlineChatCardState extends State<_InlineChatCard> {
  final _ctrl = TextEditingController();

  @override
  void dispose() {
    _ctrl.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final c = widget.card;
    final scheme = Theme.of(context).colorScheme;
    return Card(
      elevation: 0,
      color: scheme.secondaryContainer.withValues(alpha: 0.45),
      shape: RoundedRectangleBorder(
        borderRadius: BorderRadius.circular(14),
        side: BorderSide(color: scheme.outlineVariant),
      ),
      child: Padding(
        padding: const EdgeInsets.all(12),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Row(
              children: [
                Icon(
                  c.isSecretRequest
                      ? Icons.key_outlined
                      : Icons.help_outline_rounded,
                  size: 18,
                  color: scheme.primary,
                ),
                const SizedBox(width: 6),
                Expanded(
                  child: Text(
                    c.isSecretRequest
                        ? 'Secret requested: ${c.secretName}'
                        : (c.bot.isNotEmpty ? c.bot : 'Question'),
                    style: Theme.of(context).textTheme.labelLarge,
                  ),
                ),
              ],
            ),
            const SizedBox(height: 6),
            if (c.isQuestion) ...[
              Text(c.question, style: Theme.of(context).textTheme.bodyMedium),
              if (c.options.isNotEmpty) ...[
                const SizedBox(height: 8),
                Wrap(
                  spacing: 6,
                  runSpacing: 6,
                  children: [
                    for (final opt in c.options)
                      ActionChip(
                        label: Text(opt),
                        onPressed:
                            widget.busy ? null : () => widget.onAnswer(opt),
                      ),
                  ],
                ),
              ],
              if (c.allowFreeText) ...[
                const SizedBox(height: 8),
                Row(
                  children: [
                    Expanded(
                      child: TextField(
                        controller: _ctrl,
                        decoration: const InputDecoration(
                          hintText: 'Your answer',
                          isDense: true,
                          border: OutlineInputBorder(),
                        ),
                      ),
                    ),
                    const SizedBox(width: 8),
                    FilledButton(
                      onPressed: widget.busy
                          ? null
                          : () {
                              final txt = _ctrl.text.trim();
                              if (txt.isNotEmpty) widget.onAnswer(txt);
                            },
                      child: const Text('Answer'),
                    ),
                  ],
                ),
              ],
            ] else if (c.isSecretRequest) ...[
              if (c.secretReason != null && c.secretReason!.isNotEmpty)
                Padding(
                  padding: const EdgeInsets.only(bottom: 6),
                  child: Text(
                    c.secretReason!,
                    style: Theme.of(context).textTheme.bodySmall,
                  ),
                ),
              TextField(
                controller: _ctrl,
                obscureText: true,
                enableSuggestions: false,
                autocorrect: false,
                decoration: InputDecoration(
                  hintText: 'Enter ${c.secretKind}',
                  isDense: true,
                  border: const OutlineInputBorder(),
                ),
              ),
              const SizedBox(height: 8),
              Row(
                children: [
                  FilledButton(
                    onPressed: widget.busy
                        ? null
                        : () {
                            final val = _ctrl.text;
                            if (val.isNotEmpty) widget.onSubmitSecret(val);
                          },
                    child: const Text('Save secret'),
                  ),
                  const SizedBox(width: 8),
                  TextButton(
                    onPressed: widget.busy ? null : widget.onDecline,
                    child: const Text('Decline'),
                  ),
                ],
              ),
            ],
            if (c.isQuestion)
              Align(
                alignment: Alignment.centerRight,
                child: TextButton(
                  onPressed: widget.busy ? null : widget.onDecline,
                  child: const Text('Decline'),
                ),
              ),
          ],
        ),
      ),
    );
  }
}
