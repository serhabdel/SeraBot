/// Jump-to-latest logic for the chat list. The list is built with
/// `reverse: true`, so scroll offset 0 is the newest message.
library;

/// Offset (in logical pixels) from the newest message that still counts as
/// "at the bottom". Matches the desktop console.
const double kStickBottomPx = 80;

bool nearBottom(double pixels) => pixels < kStickBottomPx;

/// "3", or "99+" for 100 and more; null when there is nothing unseen.
String? unseenBadge(int count) {
  if (count <= 0) {
    return null;
  }
  return count > 99 ? '99+' : '$count';
}

/// Unseen-message count after the list changed. Reading at the bottom resets
/// it; new assistant messages appended at the tail while scrolled away add to
/// it. Older pages prepended in front (`before` pagination) and own user sends
/// never inflate the unseen badge.
int nextUnseen({
  required int unseen,
  required int previousCount,
  required int count,
  required bool atBottom,
  bool prepended = false,
  int? incomingReplies,
}) {
  if (atBottom) {
    return 0;
  }
  if (prepended) {
    return unseen;
  }
  if (incomingReplies != null) {
    return incomingReplies > 0 ? unseen + incomingReplies : unseen;
  }
  if (count > previousCount) {
    return unseen + (count - previousCount);
  }
  return unseen;
}

class UnseenDelta {
  const UnseenDelta({
    required this.prepended,
    required this.incomingReplies,
  });

  final bool prepended;
  final int incomingReplies;
}

/// Detects whether older messages were prepended before [previousHeadId] and
/// counts only non-user messages appended after [previousCount].
UnseenDelta computeUnseenDelta({
  required String? previousHeadId,
  required int previousCount,
  required String? headId,
  required List<bool> isUserFlags,
}) {
  final count = isUserFlags.length;
  final prepended = previousHeadId != null &&
      headId != null &&
      headId != previousHeadId &&
      count > previousCount;
  if (prepended || count <= previousCount) {
    return UnseenDelta(prepended: prepended, incomingReplies: 0);
  }
  var replies = 0;
  for (var i = previousCount; i < count; i++) {
    if (!isUserFlags[i]) {
      replies++;
    }
  }
  return UnseenDelta(prepended: false, incomingReplies: replies);
}
