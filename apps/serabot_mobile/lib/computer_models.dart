// Computer control (0.75.5, `docs/specs/deskdive-computer-control.md`): the
// live session the desktop holds, and a readable form of `pc_act` approvals.
// The phone can watch and stop a session. It cannot start one.

import 'dart:convert';

import 'models.dart';

/// `computer` in `GET /v1/local/status`.
class ComputerSession {
  const ComputerSession({
    required this.bot,
    required this.mode,
    required this.state,
    required this.endsAt,
  });

  final String bot;

  /// `view` or `control`. Anything else is shown as control, the stronger one.
  final String mode;

  /// `ready`, `paused` or `reviewing`.
  final String state;

  /// Local deadline, from `expires_in_secs` at the time of the read.
  final DateTime endsAt;

  bool get viewOnly => mode == 'view';

  Duration remaining(DateTime now) {
    final left = endsAt.difference(now);
    return left.isNegative ? Duration.zero : left;
  }

  /// Null when there is no live session: the key is missing or null (older
  /// server or nothing running), it is malformed, or it has ended.
  static ComputerSession? fromStatus(
    Map<String, dynamic> json,
    DateTime now,
  ) {
    final raw = json['computer'];
    if (raw is! Map<String, dynamic>) {
      return null;
    }
    final bot = raw['bot'];
    final mode = raw['mode'];
    final state = raw['state'];
    final secs = raw['expires_in_secs'];
    if (bot is! String || bot.isEmpty || bot.length > 64 || secs is! num) {
      return null;
    }
    final seconds = secs.toInt().clamp(0, 1800);
    if (state == 'stopped' || seconds <= 0) {
      return null;
    }
    return ComputerSession(
      bot: bot,
      mode: mode == 'view' ? 'view' : 'control',
      state: state is String ? state : 'ready',
      endsAt: now.add(Duration(seconds: seconds)),
    );
  }
}

/// "14:05" left.
String countdownLabel(Duration left) {
  final total = left.inSeconds;
  final seconds = (total % 60).toString().padLeft(2, '0');
  return '${total ~/ 60}:$seconds';
}

/// The tool that moves the mouse and types on the member's PC.
const pcActTool = 'pc_act';

/// "Always allow" is never offered for critical actions or for `pc_act`.
bool offersAlwaysAllow(ApprovalItem item) =>
    !item.isCritical && item.tool != pcActTool;

/// The risk tier to show. `pc_act` is always critical.
String approvalTier(ApprovalItem item) => item.tool == pcActTool
    ? 'critical'
    : (item.riskTier ?? 'standard').trim().toLowerCase();

String approvalToolLabel(String tool) =>
    tool == pcActTool ? 'Control your PC' : tool;

/// What a `pc_act` approval will do, in plain words.
class PcActionView {
  const PcActionView(this.title, {this.text, this.note});

  final String title;

  /// Text that will be typed on the PC, exactly as the card received it.
  final String? text;

  /// A warning the person should read before approving.
  final String? note;
}

const _unreadable = PcActionView(
  'This action could not be read',
  note: 'Deny it if you are not sure what it does.',
);

/// Reads the approval's canonical arguments (`{"action": {...}}`), which the
/// server cuts at 600 characters for long text.
PcActionView describePcAction(ApprovalItem item) {
  final payload = splitApprovalSummary(item.summary).payload;
  if (payload == null) {
    return const PcActionView(
      'The action details are hidden',
      note: 'The content policy withheld them. Deny if you are not sure.',
    );
  }
  Object? decoded;
  try {
    decoded = jsonDecode(payload);
  } on FormatException {
    return _cutText(payload);
  }
  final action = decoded is Map ? decoded['action'] : null;
  if (action is! Map || action.length != 1) {
    return _unreadable;
  }
  final kind = action.keys.first;
  final value = action.values.first;
  if (kind == 'text' && value is String) {
    return _typed(value);
  }
  if (kind == 'key' && value is List && value.every((k) => k is String)) {
    return PcActionView('Press ${value.map((k) => visible('$k')).join(' + ')}');
  }
  if (value is! Map) {
    return _unreadable;
  }
  switch (kind) {
    case 'click':
      final at = _point(value);
      if (at == null) {
        return _unreadable;
      }
      final button = switch (value['button']) {
        'right' => 'Right click',
        'middle' => 'Middle click',
        _ => 'Left click',
      };
      final count = value['count'];
      final times = count is num && count > 1 ? ', ${count.toInt()} times' : '';
      return PcActionView('$button$times at $at');
    case 'move':
      final at = _point(value);
      return at == null ? _unreadable : PcActionView('Move the mouse to $at');
    case 'drag':
      final from = _point(value['from']);
      final to = _point(value['to']);
      return from == null || to == null
          ? _unreadable
          : PcActionView('Drag from $from to $to');
    case 'scroll':
      final at = _point(value);
      final delta = value['delta'];
      return at == null || delta is! num
          ? _unreadable
          : PcActionView('Scroll by ${delta.toInt()} at $at');
    case 'wait':
      final ms = value['ms'];
      return ms is num
          ? PcActionView('Wait ${(ms / 1000).toStringAsFixed(1)} seconds')
          : _unreadable;
  }
  return _unreadable;
}

PcActionView _typed(String text, {bool cut = false}) {
  final notes = [
    if (cut)
      'Only the start of the text is shown here. Deny if you are not sure '
          'about the rest.',
    if (text.contains('\n'))
      'It contains line breaks, which can press Enter and send or submit.',
  ];
  return PcActionView(
    'Type this text on your PC',
    text: visible(text),
    note: notes.isEmpty ? null : notes.join(' '),
  );
}

/// Long text is cut mid-string, so the payload is not valid JSON any more.
PcActionView _cutText(String payload) {
  const marker = '{"action":{"text":"';
  if (!payload.startsWith(marker)) {
    return _unreadable;
  }
  var body = payload.substring(marker.length);
  // Drop the ellipsis and any half escape sequence left by the cut.
  body = body.replaceFirst(RegExp(r'(\u2026|\.\.\.)$'), '');
  for (var trim = 0; trim <= 6 && trim <= body.length; trim++) {
    try {
      final text = jsonDecode('"${body.substring(0, body.length - trim)}"');
      if (text is String) {
        return _typed(text, cut: true);
      }
    } on FormatException {
      continue;
    }
  }
  return _unreadable;
}

/// Invisible and direction-changing characters are spelled out, so the card
/// cannot show one thing while the PC types another.
String visible(String raw) {
  final out = StringBuffer();
  for (final rune in raw.runes) {
    final hidden =
        (rune < 0x20 && rune != 0x0a) ||
        (rune >= 0x7f && rune < 0xa0) ||
        (rune >= 0x200b && rune <= 0x200f) ||
        (rune >= 0x202a && rune <= 0x202e) ||
        (rune >= 0x2060 && rune <= 0x2069) ||
        rune == 0xfeff;
    if (hidden) {
      out.write('[U+${rune.toRadixString(16).toUpperCase().padLeft(4, '0')}]');
    } else {
      out.writeCharCode(rune);
    }
  }
  return out.toString();
}

String? _point(Object? raw) {
  if (raw is! Map) {
    return null;
  }
  final x = raw['x'];
  final y = raw['y'];
  if (x is! num || y is! num) {
    return null;
  }
  return '${(x * 100).round()}% across, ${(y * 100).round()}% down';
}
