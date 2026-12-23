import 'dart:async';

import 'package:material_ui/material_ui.dart';

import '../app_state.dart';
import '../computer_models.dart';
import '../models.dart';

/// The live computer control session, with a countdown and the remote stop.
/// Takes no space when nothing is running. There is no remote start.
class ComputerSessionCard extends StatefulWidget {
  const ComputerSessionCard({super.key, required this.app});
  final AppState app;

  @override
  State<ComputerSessionCard> createState() => _ComputerSessionCardState();
}

class _ComputerSessionCardState extends State<ComputerSessionCard> {
  /// Paused and reviewing changes have no event, so the card asks again.
  static const _pollEvery = 15;

  Timer? _tick;
  int _ticks = 0;

  @override
  void initState() {
    super.initState();
    widget.app.addListener(_sync);
    _sync();
  }

  @override
  void dispose() {
    widget.app.removeListener(_sync);
    _tick?.cancel();
    super.dispose();
  }

  void _sync() {
    if (widget.app.computer == null) {
      _tick?.cancel();
      _tick = null;
    } else {
      _tick ??= Timer.periodic(const Duration(seconds: 1), (_) => _onTick());
    }
    if (mounted) {
      setState(() {});
    }
  }

  void _onTick() {
    final app = widget.app;
    final session = app.computer;
    if (session == null || !mounted) {
      return;
    }
    if (session.remaining(app.now()) == Duration.zero) {
      app.expireComputer();
      return;
    }
    _ticks++;
    if (app.foreground && _ticks % _pollEvery == 0) {
      app.refreshComputer();
    }
    setState(() {});
  }

  Future<void> _stop() async {
    final messenger = ScaffoldMessenger.of(context);
    if (await widget.app.stopComputer()) {
      messenger.showSnackBar(
        const SnackBar(content: Text('Computer control stopped.')),
      );
    }
  }

  @override
  Widget build(BuildContext context) {
    final app = widget.app;
    final session = app.computer;
    if (session == null) {
      return const SizedBox.shrink();
    }
    final scheme = Theme.of(context).colorScheme;
    final text = Theme.of(context).textTheme;
    final on = scheme.onTertiaryContainer;
    final mode = session.viewOnly ? 'View only' : 'Can control';
    final state = switch (session.state) {
      'paused' => 'Paused because someone is using the PC.',
      'reviewing' => 'Waiting for a confirmation on the PC.',
      _ =>
        session.viewOnly
            ? 'The bot can see your screen.'
            : 'The bot can see your screen and use the mouse and keyboard.',
    };
    final left = countdownLabel(session.remaining(app.now()));
    return Card(
      key: const Key('computer-card'),
      margin: const EdgeInsets.only(bottom: 8),
      color: scheme.tertiaryContainer,
      child: Padding(
        padding: const EdgeInsets.all(12),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            Semantics(
              container: true,
              header: true,
              child: Row(
                children: [
                  Icon(Icons.desktop_windows_outlined, color: on),
                  const SizedBox(width: 8),
                  Expanded(
                    child: Text(
                      'Computer control is on',
                      style: text.titleMedium?.copyWith(color: on),
                    ),
                  ),
                ],
              ),
            ),
            const SizedBox(height: 6),
            Text(
              '${session.bot} · $mode',
              style: text.titleSmall?.copyWith(color: on),
            ),
            Text(state, style: text.bodySmall?.copyWith(color: on)),
            const SizedBox(height: 4),
            Text(
              '$left left',
              key: const Key('computer-countdown'),
              style: text.headlineSmall?.copyWith(color: on),
            ),
            Text(
              'Started on your PC. Only the PC can start a session.',
              style: text.bodySmall?.copyWith(color: on),
            ),
            if (app.computerStale) ...[
              const SizedBox(height: 4),
              Text(
                'Could not reach the server, so this may be out of date.',
                style: text.bodySmall?.copyWith(color: on),
              ),
            ],
            if (app.computerStopError != null) ...[
              const SizedBox(height: 8),
              Semantics(
                liveRegion: true,
                child: Container(
                  key: const Key('computer-stop-error'),
                  padding: const EdgeInsets.all(8),
                  decoration: BoxDecoration(
                    color: scheme.errorContainer,
                    borderRadius: BorderRadius.circular(8),
                  ),
                  child: Text(
                    app.computerStopError!,
                    style: TextStyle(color: scheme.onErrorContainer),
                  ),
                ),
              ),
            ],
            const SizedBox(height: 8),
            FilledButton.icon(
              key: const Key('computer-stop'),
              style: FilledButton.styleFrom(
                backgroundColor: scheme.error,
                foregroundColor: scheme.onError,
                minimumSize: const Size(48, 48),
              ),
              onPressed: app.computerStopping ? null : _stop,
              icon: app.computerStopping
                  ? const SizedBox(
                      width: 18,
                      height: 18,
                      child: CircularProgressIndicator(strokeWidth: 2),
                    )
                  : const Icon(Icons.stop_circle_outlined),
              label: Text(app.computerStopping ? 'Stopping…' : 'Stop'),
            ),
          ],
        ),
      ),
    );
  }
}

/// The readable body of a `pc_act` approval, shared by every approval card.
class PcActionDetails extends StatelessWidget {
  const PcActionDetails(this.item, {super.key});
  final ApprovalItem item;

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    final text = Theme.of(context).textTheme;
    final view = describePcAction(item);
    return Column(
      key: Key('pc-action-${item.id}'),
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        const SizedBox(height: 8),
        Text(view.title, style: text.titleSmall),
        if (view.text != null) ...[
          const SizedBox(height: 4),
          Container(
            padding: const EdgeInsets.all(8),
            constraints: const BoxConstraints(maxHeight: 180),
            decoration: BoxDecoration(
              color: scheme.surface,
              border: Border.all(color: scheme.outlineVariant),
              borderRadius: BorderRadius.circular(8),
            ),
            child: SingleChildScrollView(
              child: SelectableText(
                view.text!,
                style: text.bodyMedium?.copyWith(
                  fontFamily: 'monospace',
                  color: scheme.onSurface,
                ),
              ),
            ),
          ),
        ],
        if (view.note != null) ...[
          const SizedBox(height: 4),
          Row(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              Icon(Icons.warning_amber_rounded, size: 18, color: scheme.error),
              const SizedBox(width: 6),
              Expanded(child: Text(view.note!, style: text.bodySmall)),
            ],
          ),
        ],
      ],
    );
  }
}
