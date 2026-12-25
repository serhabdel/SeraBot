import 'dart:async';
import 'dart:convert';
import 'dart:math';

import 'package:http/http.dart' as http;

import 'alerts_models.dart';
import 'bot_library_models.dart';
import 'chat_models.dart';
import 'collections_models.dart';
import 'computer_models.dart';
import 'health_models.dart';
import 'costs_models.dart';
import 'governance_models.dart';
import 'integrity_models.dart';
import 'jobs_models.dart';
import 'mail_models.dart';
import 'models.dart';
import 'tools_studio_models.dart';
import 'usage_insights_models.dart';
import 'validation.dart';
import 'workflows_models.dart';

const _maxResponseBytes = 2 * 1024 * 1024;

/// A thumbnail that would need more than this is refused rather than
/// rendered (0.74.9 library thumbnails).
const _maxThumbnailBytes = 20 * 1024 * 1024;

enum ApiErrorKind { validation, http, transport, invalidResponse, tooLarge }

class ApiException implements Exception {
  ApiException(this.kind, {this.statusCode, this.detail, this.retryAfter});

  final ApiErrorKind kind;
  final int? statusCode;
  final String? detail;

  /// The server's `Retry-After` on a 429 or 503, when it sent one.
  final Duration? retryAfter;

  bool get unknownOutcome {
    if (kind == ApiErrorKind.validation) {
      return false;
    }
    if (kind == ApiErrorKind.http && statusCode != null) {
      final c = statusCode!;
      if (c >= 400 && c <= 407) {
        return false;
      }
      if (c >= 409 && c <= 499) {
        return false;
      }
    }
    return true;
  }

  String messageForUser() {
    switch (kind) {
      case ApiErrorKind.validation:
        return detail ?? 'Invalid input.';
      case ApiErrorKind.http:
        final c = statusCode ?? 0;
        final d = detail;
        if (d != null && d.isNotEmpty && c != 401 && c != 403 && c != 429) {
          return d;
        }
        if (c == 401) {
          return 'Your session has expired. Sign in again.';
        }
        if (c == 403) {
          return 'Forbidden (403). Server policy or data-egress approval blocks this request.';
        }
        if (c == 429) {
          final wait = retryAfter;
          if (wait != null) {
            return 'Rate limited (429). Retry in ${max(1, wait.inSeconds)} seconds.';
          }
          return 'Rate limited (429). Wait at least one minute, then retry.';
        }
        if (c >= 300 && c < 400) {
          return 'Server redirected the request. Redirects are disabled; check the server URL.';
        }
        return 'Server returned HTTP $c.';
      case ApiErrorKind.transport:
        return 'Connection failed or timed out. Check the server URL, TLS certificate and tunnel.';
      case ApiErrorKind.invalidResponse:
        return 'Unexpected API response. Check server version and compatibility.';
      case ApiErrorKind.tooLarge:
        return 'Server response exceeds the 2 MiB safety limit.';
    }
  }

  @override
  String toString() => messageForUser();
}

/// The server's own `{"error": "..."}` sentence for client errors that are
/// safe to show (bounded, no control characters). Null for anything else.
/// 500/502 carry the server-authored upstream sentence (a connected service
/// failed) — showing it beats "Server returned HTTP 502", which wrongly
/// blames this app's own server.
String? serverErrorText(int status, List<int> body) {
  if (!const {400, 404, 409, 413, 422, 500, 502, 503}.contains(status) ||
      body.length > 8192) {
    return null;
  }
  try {
    final v = jsonDecode(utf8.decode(body));
    if (v is Map<String, dynamic> && v['error'] is String) {
      final s = (v['error'] as String).trim();
      if (s.isNotEmpty &&
          s.runes.length <= 512 &&
          !s.runes.any((r) => r <= 0x1f || (r >= 0x7f && r <= 0x9f))) {
        return s;
      }
    }
  } catch (_) {}
  return null;
}

/// Pauses before the second and third try of a read.
const defaultGetRetryDelays = [
  Duration(milliseconds: 400),
  Duration(milliseconds: 1200),
];

/// A `Retry-After` longer than this is shown to the user, not waited out.
const _maxAutoRetryWait = Duration(seconds: 5);

/// Pause before a 401 is asked once more, ahead of signing the user out.
const _reverifyDelay = Duration(milliseconds: 300);

/// No bytes (data or keep-alive comment) for this long means the event
/// stream is half-open. The server sends a comment every 10 seconds.
const eventIdleTimeout = Duration(seconds: 40);

/// [base] spread by up to 20% either way so clients that lost the server
/// together do not return together.
Duration jittered(Duration base, [double? unit]) {
  final u = (unit ?? Random().nextDouble()).clamp(0.0, 1.0);
  return Duration(
    microseconds: (base.inMicroseconds * (0.8 + 0.4 * u)).round(),
  );
}

/// Seconds from a `Retry-After` header, or null when absent or not a number.
Duration? parseRetryAfter(String? value) {
  final seconds = int.tryParse((value ?? '').trim());
  if (seconds == null || seconds < 0 || seconds > 3600) {
    return null;
  }
  return Duration(seconds: seconds);
}

/// Owner API client. Token is held in memory only; never logged.
class ApiClient {
  ApiClient._(
    this._base,
    this._token,
    this._http,
    this._onUnauthorized,
    this._getRetryDelays,
  );

  final String _base;
  final String _token;
  final http.Client _http;
  final void Function()? _onUnauthorized;
  final List<Duration> _getRetryDelays;

  /// [onUnauthorized] runs on every HTTP 401 so the session can drop the
  /// stored token and return to the sign-in screen. [httpClient] is for tests.
  static ApiClient connect(
    String endpointRaw,
    String token, {
    http.Client? httpClient,
    void Function()? onUnauthorized,
    List<Duration> getRetryDelays = defaultGetRetryDelays,
  }) {
    final base = validateEndpoint(endpointRaw);
    if (!validToken(token)) {
      throw ApiException(
        ApiErrorKind.validation,
        detail: 'API token must contain 32–512 visible ASCII characters, without spaces.',
      );
    }
    return ApiClient._(
      base,
      token,
      httpClient ?? http.Client(),
      onUnauthorized,
      getRetryDelays,
    );
  }

  void close() {
    _http.close();
  }

  Uri _uri(List<String> segments, [Map<String, String>? query]) {
    final path = segments.join('/');
    var uri = Uri.parse('$_base/$path');
    if (query != null && query.isNotEmpty) {
      uri = uri.replace(queryParameters: query);
    }
    return uri;
  }

  /// One authenticated request. Redirects are never followed: the bearer
  /// token must not travel to another URL.
  ///
  /// A read (GET) is tried again after a dropped connection, a 502/503/504, or
  /// a 429 whose `Retry-After` is short. Writes are never repeated: they may
  /// have reached the server.
  Future<http.Response> _send(
    String method,
    Uri uri, {
    List<int>? bodyBytes,
    Map<String, String>? extraHeaders,
    String accept = 'application/json',
    Duration timeout = const Duration(seconds: 20),
  }) async {
    final retries = method == 'GET' ? _getRetryDelays : const <Duration>[];
    var attempt = 0;
    while (true) {
      final http.Response response;
      try {
        final req = http.Request(method, uri)
          ..followRedirects = false
          ..headers.addAll({
            'Authorization': 'Bearer $_token',
            'Accept': accept,
            'X-SeraBot-Client': 'mobile',
            ...?extraHeaders,
          });
        if (bodyBytes != null) {
          req.bodyBytes = bodyBytes;
        }
        final streamed = await _http.send(req).timeout(timeout);
        response = await http.Response.fromStream(streamed).timeout(timeout);
      } catch (_) {
        if (attempt >= retries.length) {
          throw ApiException(ApiErrorKind.transport);
        }
        await Future<void>.delayed(jittered(retries[attempt++]));
        continue;
      }
      final code = response.statusCode;
      if (attempt < retries.length &&
          (code == 429 || code == 502 || code == 503 || code == 504)) {
        final hinted = parseRetryAfter(response.headers['retry-after']);
        if (hinted == null || hinted <= _maxAutoRetryWait) {
          await Future<void>.delayed(jittered(hinted ?? retries[attempt]));
          attempt++;
          continue;
        }
      }
      return response;
    }
  }

  Future<Map<String, dynamic>> _request(
    String method,
    List<String> segments, {
    Map<String, String>? query,
    Map<String, dynamic>? body,
  }) async {
    final uri = _uri(segments, query);
    Future<http.Response> send() => _send(
      method,
      uri,
      bodyBytes: body == null ? null : utf8.encode(jsonEncode(body)),
      extraHeaders: {if (body != null) 'Content-Type': 'application/json'},
    );
    var response = await send();
    if (response.statusCode == 401) {
      // The server rejects before running a handler, so asking again is safe
      // for every method. One proxy or auth hiccup must not sign the user out.
      await Future<void>.delayed(_reverifyDelay);
      response = await send();
    }
    if (response.statusCode == 401) {
      _onUnauthorized?.call();
      throw ApiException(ApiErrorKind.http, statusCode: 401);
    }
    if (response.statusCode >= 300 && response.statusCode < 400) {
      throw ApiException(ApiErrorKind.http, statusCode: response.statusCode);
    }
    if (response.statusCode < 200 || response.statusCode >= 300) {
      throw ApiException(
        ApiErrorKind.http,
        statusCode: response.statusCode,
        detail: serverErrorText(response.statusCode, response.bodyBytes),
        retryAfter: parseRetryAfter(response.headers['retry-after']),
      );
    }

    final bytes = response.bodyBytes;
    if (bytes.length > _maxResponseBytes) {
      throw ApiException(ApiErrorKind.tooLarge);
    }
    if (bytes.isEmpty) {
      return <String, dynamic>{};
    }

    try {
      final decoded = jsonDecode(utf8.decode(bytes));
      if (decoded is! Map<String, dynamic>) {
        throw ApiException(ApiErrorKind.invalidResponse);
      }
      return decoded;
    } catch (e) {
      if (e is ApiException) {
        rethrow;
      }
      throw ApiException(ApiErrorKind.invalidResponse);
    }
  }

  void _checkId(String id) {
    if (!validId(id)) {
      throw ApiException(
        ApiErrorKind.validation,
        detail: 'IDs must be 1–128 ASCII letters, digits, underscores, colons or hyphens.',
      );
    }
  }

  TaskInfo _checkTask(TaskInfo task) {
    if (!validId(task.id)) {
      throw ApiException(ApiErrorKind.invalidResponse);
    }
    return task;
  }

  /// The signed-in user.
  Future<UserInfo> me() async {
    final json = await _request('GET', ['v1', 'me']);
    final raw = json['user'] is Map<String, dynamic> ? json['user'] : json;
    return UserInfo.fromJson(raw as Map<String, dynamic>);
  }

  /// Revoke the session on the server. Callers delete the local token
  /// regardless of the outcome.
  Future<void> logout() async {
    await _request('POST', ['v1', 'auth', 'logout'], body: const {});
  }

  Future<HealthInfo> health() async {
    final json = await _request('GET', ['v1', 'health']);
    return HealthInfo.fromJson(json);
  }

  /// Voice, speech, and OCR readiness for this server.
  Future<VoiceSettings> voiceSettings() async {
    final json = await _request('GET', ['v1', 'settings', 'voice']);
    return VoiceSettings.fromJson(json);
  }

  /// Save the voice/OCR settings. Admin only; a member gets 403.
  Future<void> saveVoiceSettings({
    String? speechModel,
    String? voiceId,
    String? replyMode,
    bool? ocrEnabled,
    String? ocrModel,
  }) async {
    if (replyMode != null && replyMode != 'text' && replyMode != 'voice') {
      throw ApiException(
        ApiErrorKind.validation,
        detail: 'Reply mode must be text or voice.',
      );
    }
    await _request(
      'PUT',
      ['v1', 'settings', 'voice'],
      body: {
        'speech_model': ?speechModel,
        'voice_id': ?voiceId,
        'reply_mode': ?replyMode,
        'ocr_enabled': ?ocrEnabled,
        'ocr_model': ?ocrModel,
      },
    );
  }

  /// The reply mode selected for one conversation.
  Future<ReplyMode> replyMode(String conversationId) async {
    _checkId(conversationId);
    final json = await _request('GET', [
      'v1',
      'conversations',
      conversationId,
      'reply-mode',
    ]);
    return ReplyMode.fromJson(json);
  }

  /// Switch one conversation between text and voice replies.
  Future<ReplyMode> setReplyMode(String conversationId, String mode) async {
    _checkId(conversationId);
    if (mode != 'text' && mode != 'voice') {
      throw ApiException(
        ApiErrorKind.validation,
        detail: 'Reply mode must be text or voice.',
      );
    }
    final json = await _request(
      'PUT',
      ['v1', 'conversations', conversationId, 'reply-mode'],
      body: {'mode': mode},
    );
    return ReplyMode.fromJson(json);
  }

  Future<Catalog> models(String conversationId) async {
    _checkId(conversationId);
    final json = await _request(
      'GET',
      ['v1', 'models'],
      query: {'conversation_id': conversationId},
    );
    return Catalog.fromJson(json);
  }

  /// The conversation's goal and checklist, or null on an older server.
  Future<ChatPlan?> conversationPlan(String conversationId) async {
    _checkId(conversationId);
    try {
      final json = await _request('GET', [
        'v1',
        'conversations',
        conversationId,
        'plan',
      ]);
      final raw = json['plan'];
      if (raw is Map<String, dynamic>) {
        return ChatPlan.parse(raw);
      }
      return null;
    } on ApiException catch (e) {
      if (e.kind == ApiErrorKind.http && e.statusCode == 404) {
        return null;
      }
      rethrow;
    }
  }

  Future<List<ChatMessage>> history(String conversationId) async {
    _checkId(conversationId);
    final json = await _request(
      'GET',
      ['v1', 'conversations', conversationId, 'messages'],
      query: {'limit': '100'},
    );
    final list = json['messages'] as List<dynamic>? ?? [];
    if (list.length > 100) {
      throw ApiException(ApiErrorKind.invalidResponse);
    }
    return list
        .map((e) => ChatMessage.fromJson(e as Map<String, dynamic>))
        .toList();
  }

  Future<Selection> selectModel(
    String conversationId,
    Selection selection,
  ) async {
    _checkId(conversationId);
    if (!selection.isAuto) {
      if (selection.provider.isEmpty ||
          selection.provider.length > 128 ||
          selection.model.isEmpty ||
          selection.model.length > 256) {
        throw ApiException(
          ApiErrorKind.validation,
          detail: 'Choose a provider and model from the server catalog.',
        );
      }
    }
    final json = await _request('PUT', [
      'v1',
      'conversations',
      conversationId,
      'model',
    ], body: selection.toJson());
    return Selection.fromJson(json['selection'] as Map<String, dynamic>);
  }

  Future<TaskInfo> submit(
    String conversationId,
    String text, {
    List<String> attachments = const [],
  }) async {
    _checkId(conversationId);
    if (attachments.length > maxAttachments || !attachments.every(validId)) {
      throw ApiException(
        ApiErrorKind.validation,
        detail: 'Attach at most 6 files.',
      );
    }
    final textOk =
        validText(text) || (attachments.isNotEmpty && text.trim().isEmpty);
    if (!textOk) {
      throw ApiException(
        ApiErrorKind.validation,
        detail: 'Enter 1–8,000 characters of message text.',
      );
    }
    final json = await _request(
      'POST',
      ['v1', 'messages'],
      body: {
        'conversation_id': conversationId,
        'text': text,
        if (attachments.isNotEmpty) 'attachments': attachments,
      },
    );
    return _checkTask(TaskInfo.fromJson(json['task'] as Map<String, dynamic>));
  }

  /// All of this user's conversations, in the server's order (the same
  /// `GET /v1/conversations` the desktop rail reads), following the cursor.
  Future<List<ConversationSummary>> conversations({
    bool includeArchived = false,
    int pageSize = 100,
    int maxPages = 10,
  }) async {
    final out = <ConversationSummary>[];
    String? cursor;
    for (var page = 0; page < maxPages; page++) {
      final json = await _request(
        'GET',
        ['v1', 'conversations'],
        query: {
          'limit': '$pageSize',
          'include_archived': includeArchived ? 'true' : 'false',
          'cursor': ?cursor,
        },
      );
      final ConversationPage parsed;
      try {
        parsed = ConversationPage.fromJson(json, pageSize);
      } catch (_) {
        throw ApiException(ApiErrorKind.invalidResponse);
      }
      for (final c in parsed.conversations) {
        if (!validId(c.id)) {
          throw ApiException(ApiErrorKind.invalidResponse);
        }
      }
      out.addAll(parsed.conversations);
      cursor = parsed.nextCursor;
      if (cursor == null || cursor.isEmpty) {
        break;
      }
    }
    return out;
  }

  /// Full-text message search (`GET /v1/conversations/search?q=...&bot=...&
  /// limit=...`, 0.74.2): UID-scoped, searches message content and titles,
  /// deduplicates by conversation (newest match first) and returns bounded
  /// ~160-char snippets. Queries under 2 characters return no hits without
  /// hitting the server, mirroring the desktop; an older server answering
  /// 404 also yields an empty hit list instead of an error.
  Future<List<ConversationSearchHit>> searchConversations(
    String query, {
    String? bot,
    int limit = 15,
  }) async {
    final q = query.trim();
    if (q.runes.length < 2 || q.runes.length > 200) {
      return const [];
    }
    final queryParams = <String, String>{
      'q': q,
      'limit': '${limit.clamp(1, 50)}',
      if (bot != null && bot.trim().isNotEmpty) 'bot': bot.trim(),
    };
    final json = await _requestOptional(
      'GET',
      ['v1', 'conversations', 'search'],
      query: queryParams,
    );
    if (json == null) {
      return const [];
    }
    try {
      return parseConversationSearchHits(json);
    } catch (_) {
      throw ApiException(ApiErrorKind.invalidResponse);
    }
  }

  /// A new node in the tree. [kind] direct/room sit under a section or group.
  Future<ConversationSummary> createChat({
    required ConversationKind kind,
    required String slug,
    String? parentId,
    String? title,
  }) async {
    if (!validSlug(slug)) {
      throw ApiException(
        ApiErrorKind.validation,
        detail: 'Slug must be a lowercase slug of at most 32 characters.',
      );
    }
    final t = title?.trim();
    if (t != null && t.isNotEmpty && (t.runes.length > 120)) {
      throw ApiException(
        ApiErrorKind.validation,
        detail: 'Names must be 1-120 characters.',
      );
    }
    final json = await _request(
      'POST',
      ['v1', 'conversations'],
      body: {
        'kind': kind.apiValue,
        'slug': slug,
        'parent_id': ?parentId,
        if (t != null && t.isNotEmpty) 'title': t,
      },
    );
    return ConversationSummary.fromJson(
      json['conversation'] as Map<String, dynamic>,
    );
  }

  /// `POST /v1/groups`: a group chat with its members in one step.
  Future<ConversationSummary> createGroupChat(
    String name,
    List<String> members,
  ) async {
    final n = name.trim();
    if (n.isEmpty || n.runes.length > 60) {
      throw ApiException(
        ApiErrorKind.validation,
        detail: 'Give the group a name of 1 to 60 characters.',
      );
    }
    final json = await _request(
      'POST',
      ['v1', 'groups'],
      body: {'name': n, 'members': members},
    );
    return ConversationSummary.fromJson(json['group'] as Map<String, dynamic>);
  }

  Future<void> renameConversation(String id, String title) async {
    _checkId(id);
    final t = title.trim();
    if (t.isEmpty || t.runes.length > 120) {
      throw ApiException(
        ApiErrorKind.validation,
        detail: 'Title must be 1-120 characters.',
      );
    }
    await _request('PATCH', ['v1', 'conversations', id], body: {'title': t});
  }

  Future<void> archiveConversation(String id) async {
    _checkId(id);
    await _request('DELETE', ['v1', 'conversations', id]);
  }

  /// Undo [archiveConversation].
  Future<void> unarchiveConversation(String id) async {
    _checkId(id);
    await _request('POST', [
      'v1',
      'conversations',
      id,
      'unarchive',
    ], body: const {});
  }

  /// Stop the running turn of one conversation.
  Future<void> cancelTurn(String id) async {
    _checkId(id);
    await _request('POST', [
      'v1',
      'conversations',
      id,
      'cancel',
    ], body: const {});
  }

  Future<List<LibraryEntry>> library(String conversationId) async {
    _checkId(conversationId);
    final json = await _request('GET', [
      'v1',
      'conversations',
      conversationId,
      'library',
    ]);
    final list = json['artifacts'];
    if (list is! List || list.length > 100) {
      throw ApiException(ApiErrorKind.invalidResponse);
    }
    try {
      final items = list
          .map((e) => LibraryEntry.fromJson(e as Map<String, dynamic>))
          .toList();
      if (items.any((e) => !validHash(e.hash))) {
        throw ApiException(ApiErrorKind.invalidResponse);
      }
      return items;
    } on ApiException {
      rethrow;
    } catch (_) {
      throw ApiException(ApiErrorKind.invalidResponse);
    }
  }

  /// Upload one chat attachment (raw bytes, `X-Filename`), same route as the
  /// desktop. Returns the attachment to reference in the next message.
  Future<AttachmentInfo> uploadAttachment(
    String conversationId,
    String filename,
    List<int> bytes,
  ) async {
    _checkId(conversationId);
    if (bytes.isEmpty) {
      throw ApiException(
        ApiErrorKind.validation,
        detail: 'That file is empty.',
      );
    }
    if (bytes.length > maxAttachmentBytes) {
      throw ApiException(
        ApiErrorKind.validation,
        detail: 'Files must be 25 MB or smaller.',
      );
    }
    if (!validAttachmentName(filename)) {
      throw ApiException(
        ApiErrorKind.validation,
        detail: 'That file type is not supported. Use images, PDF, Office, text, markdown or CSV files.',
      );
    }
    final response = await _send(
      'POST',
      _uri(['v1', 'conversations', conversationId, 'attachments']),
      bodyBytes: bytes,
      extraHeaders: {
        'X-Filename': filename.trim(),
        'Content-Type': 'application/octet-stream',
      },
      timeout: const Duration(minutes: 2),
    );
    final json = _decode(response);
    final raw = json['attachment'];
    if (raw is! Map<String, dynamic>) {
      throw ApiException(ApiErrorKind.invalidResponse);
    }
    final info = AttachmentInfo.fromJson(raw);
    if (!validId(info.id)) {
      throw ApiException(ApiErrorKind.invalidResponse);
    }
    return info;
  }

  /// Download a produced file by content hash (cap 100 MiB).
  Future<List<int>> artifactBytes(String hash) async {
    if (!validHash(hash)) {
      throw ApiException(
        ApiErrorKind.validation,
        detail: 'Invalid artifact hash.',
      );
    }
    return _fetch(['v1', 'artifacts', hash]);
  }

  /// Server-rendered preview of one artifact (0.28.0):
  /// `GET /v1/artifacts/{hash}/preview` -> `{content_type, text?, image_b64?}`.
  /// Null when the server has no preview for it (404) or the route is not
  /// shipped yet; the caller falls back to [artifactBytes].
  Future<ArtifactPreview?> artifactPreview(String hash) async {
    if (!validHash(hash)) {
      throw ApiException(
        ApiErrorKind.validation,
        detail: 'Invalid artifact hash.',
      );
    }
    final response = await _send(
      'GET',
      _uri(['v1', 'artifacts', hash, 'preview']),
    );
    if (response.statusCode == 404) {
      return null;
    }
    final json = _decode(response);
    return ArtifactPreview.fromJson(json);
  }

  /// Download one of the user's own attachments.
  Future<List<int>> attachmentBytes(String id) async {
    _checkId(id);
    return _fetch(['v1', 'attachments', id]);
  }

  Future<List<int>> _fetch(List<String> segments) async {
    final response = await _send(
      'GET',
      _uri(segments),
      accept: '*/*',
      timeout: const Duration(minutes: 2),
    );
    _checkStatus(response);
    if (response.bodyBytes.length > 100 * 1024 * 1024) {
      throw ApiException(ApiErrorKind.tooLarge);
    }
    return response.bodyBytes;
  }

  /// Bot or group picture; null when none is set or the image is not a PNG.
  Future<List<int>?> avatarBytes(String kind, String id) async {
    _checkId(id);
    final response = await _send(
      'GET',
      _uri(['v1', kind, id, 'avatar']),
      accept: 'image/*',
    );
    if (response.statusCode == 404) {
      return null;
    }
    _checkStatus(response);
    final b = response.bodyBytes;
    if (b.length > 2 * 1024 * 1024 || b.length < 8) {
      return null;
    }
    const png = [0x89, 0x50, 0x4e, 0x47];
    for (var i = 0; i < 4; i++) {
      if (b[i] != png[i]) {
        return null;
      }
    }
    return b;
  }

  Future<void> setBotAvatar(String id, List<int> png) async {
    _checkId(id);
    if (png.isEmpty || png.length > 2 * 1024 * 1024) {
      throw ApiException(
        ApiErrorKind.validation,
        detail: 'Pictures must be a PNG of at most 2 MB.',
      );
    }
    final response = await _send(
      'PUT',
      _uri(['v1', 'bots', id, 'avatar']),
      bodyBytes: png,
      extraHeaders: {'Content-Type': 'application/octet-stream'},
      timeout: const Duration(seconds: 60),
    );
    _checkStatus(response);
  }

  /// Upload or replace a channel/conversation avatar (`PUT /v1/conversations/{id}/avatar`).
  Future<void> setConversationAvatar(String id, List<int> bytes) async {
    _checkId(id);
    if (bytes.isEmpty || bytes.length > 2 * 1024 * 1024) {
      throw ApiException(
        ApiErrorKind.validation,
        detail: 'Pictures must be at most 2 MB.',
      );
    }
    final response = await _send(
      'PUT',
      _uri(['v1', 'conversations', id, 'avatar']),
      bodyBytes: bytes,
      extraHeaders: {'Content-Type': 'application/octet-stream'},
      timeout: const Duration(seconds: 60),
    );
    _checkStatus(response);
  }

  /// Speech to text for the composer mic button. The transcript is model
  /// output: the user reviews it before sending.
  Future<String> transcribe(String filename, List<int> audio) async {
    if (audio.isEmpty) {
      throw ApiException(
        ApiErrorKind.validation,
        detail: 'The recording is empty.',
      );
    }
    if (audio.length > maxAudioBytes) {
      throw ApiException(
        ApiErrorKind.validation,
        detail: 'The recording is larger than the 20 MiB limit.',
      );
    }
    final response = await _send(
      'POST',
      _uri(['v1', 'audio', 'transcribe']),
      bodyBytes: audio,
      extraHeaders: {
        'X-Audio-Filename': filename,
        'Content-Type': 'application/octet-stream',
      },
      timeout: const Duration(minutes: 2),
    );
    return Transcription.fromJson(_decode(response)).text;
  }

  Future<List<BotSummary>> bots() async {
    final json = await _request('GET', ['v1', 'bots']);
    final list = json['bots'];
    if (list is! List || list.length > 200) {
      throw ApiException(ApiErrorKind.invalidResponse);
    }
    try {
      return list
          .map((e) => BotSummary.fromJson(e as Map<String, dynamic>))
          .toList();
    } catch (_) {
      throw ApiException(ApiErrorKind.invalidResponse);
    }
  }

  Future<BotDetail> botDetail(String id) async {
    _checkId(id);
    final json = await _request('GET', ['v1', 'bots', id]);
    try {
      final d = BotDetail.fromJson(json);
      if (d.id != id) {
        throw ApiException(ApiErrorKind.invalidResponse);
      }
      return d;
    } on ApiException {
      rethrow;
    } catch (_) {
      throw ApiException(ApiErrorKind.invalidResponse);
    }
  }

  /// `PUT /v1/bots/{id}`: name, description, instructions, model, abilities.
  Future<void> updateBot(String id, Map<String, dynamic> body) async {
    _checkId(id);
    if (body.isEmpty) {
      return;
    }
    await _request('PUT', ['v1', 'bots', id], body: body);
  }

  /// `POST /v1/bots` with a name; the server derives the id.
  Future<String> createNamedBot(String name) async {
    final n = name.trim();
    if (n.isEmpty || n.runes.length > 60) {
      throw ApiException(
        ApiErrorKind.validation,
        detail: 'Give the bot a name of 1 to 60 characters.',
      );
    }
    final json = await _request('POST', ['v1', 'bots'], body: {'name': n});
    final bot = json['bot'];
    final id = bot is Map<String, dynamic> ? bot['id'] : null;
    if (id is! String || !validId(id)) {
      throw ApiException(ApiErrorKind.invalidResponse);
    }
    return id;
  }

  Future<UsageReport> usage({int days = 30}) async {
    final json = await _request(
      'GET',
      ['v1', 'usage'],
      query: {'days': '$days'},
    );
    return UsageReport.fromJson(json);
  }

  /// Channels, the PC tunnel, model speed and, for the admin, server load
  /// (`GET /v1/usage/insights`, 0.67). Counts only, never message text.
  Future<UsageInsights> usageInsights({int days = 7}) async {
    if (days < 1 || days > 90) {
      throw ApiException(
        ApiErrorKind.validation,
        detail: 'Usage days must be 1\u201390.',
      );
    }
    final json = await _request(
      'GET',
      ['v1', 'usage', 'insights'],
      query: {'days': '$days'},
    );
    return UsageInsights.fromJson(json);
  }

  /// Budget status and policy (`GET /v1/budget`, 0.75.4).
  Future<BudgetView> budget() async {
    final json = await _request('GET', ['v1', 'budget']);
    return BudgetView.fromJson(json);
  }

  /// Saves the budget policy and returns the refreshed status
  /// (`PUT /v1/budget`, 0.75.4).
  Future<BudgetView> saveBudget(BudgetUpdate update) async {
    if (!budgetModes.contains(update.mode)) {
      throw ApiException(
        ApiErrorKind.validation,
        detail: 'Unknown budget mode.',
      );
    }
    if (update.monthlyBudgetCents < 0 || update.monthlyBudgetCents > 100000000) {
      throw ApiException(
        ApiErrorKind.validation,
        detail: 'The monthly budget must be 0\u2013100000000 cents.',
      );
    }
    final json = await _request(
      'PUT',
      ['v1', 'budget'],
      body: update.toJson(),
    );
    return BudgetView.fromJson(json);
  }

  /// Cost / cache-hit leaderboard per bot and per routine
  /// (`GET /v1/analytics/route-roi`, 0.75.4).
  Future<RouteRoiReport> routeRoi({int days = 30}) async {
    if (days < 1 || days > 365) {
      throw ApiException(
        ApiErrorKind.validation,
        detail: 'ROI days must be 1\u2013365.',
      );
    }
    final json = await _request(
      'GET',
      ['v1', 'analytics', 'route-roi'],
      query: {'days': '$days'},
    );
    return RouteRoiReport.fromJson(json);
  }

  /// Preloaded tool-pack footprint per bot
  /// (`GET /v1/analytics/tool-footprint`, 0.75.4).
  Future<ToolFootprintReport> toolFootprint({int days = 30}) async {
    if (days < 1 || days > 365) {
      throw ApiException(
        ApiErrorKind.validation,
        detail: 'Footprint days must be 1\u2013365.',
      );
    }
    final json = await _request(
      'GET',
      ['v1', 'analytics', 'tool-footprint'],
      query: {'days': '$days'},
    );
    return ToolFootprintReport.fromJson(json);
  }

  /// Runs the synthetic boundary, schema and prompt-adherence checks against
  /// one provider route (`POST /v1/providers/{id}/canary`, 0.75.4).
  Future<CanaryReport> providerCanary(String providerId, {String? model}) async {
    if (!validId(providerId)) {
      throw ApiException(ApiErrorKind.validation, detail: 'Invalid provider id.');
    }
    final json = await _request(
      'POST',
      ['v1', 'providers', providerId, 'canary'],
      body: {if (model != null && model.trim().isNotEmpty) 'model': model.trim()},
    );
    return CanaryReport.fromJson(json);
  }

  /// Alerts and delivery settings for the caller (`GET /v1/alerts`, 0.68).
  Future<AlertsView> alerts() async {
    final json = await _request('GET', ['v1', 'alerts']);
    return AlertsView.fromJson(json);
  }

  /// Saves delivery choices and returns the refreshed view (`PUT /v1/alerts`).
  Future<AlertsView> saveAlerts(AlertsUpdate update) async {
    final json = await _request('PUT', ['v1', 'alerts'], body: update.toJson());
    return AlertsView.fromJson(json);
  }

  /// Sends the caller their weekly digest now (`POST /v1/alerts/digest`).
  Future<DigestPreview> sendDigestNow() async {
    final json = await _request('POST', ['v1', 'alerts', 'digest']);
    return DigestPreview.fromJson(json);
  }

  /// Downloads the caller's signed workspace bundle ZIP
  /// (`GET /v1/workspace/bundle`, 0.75.4). Secrets are never included.
  Future<List<int>> workspaceBundleExport() async {
    final response = await _send(
      'GET',
      _uri(['v1', 'workspace', 'bundle']),
      accept: 'application/zip',
      timeout: const Duration(minutes: 2),
    );
    _checkStatus(response);
    if (response.bodyBytes.length > 64 * 1024 * 1024) {
      throw ApiException(ApiErrorKind.tooLarge);
    }
    return response.bodyBytes;
  }

  /// Imports a workspace bundle ZIP (`POST /v1/workspace/import`, 0.75.4).
  /// `mode` is 'skip', 'rename' or 'overwrite'. Returns the report JSON.
  Future<Map<String, dynamic>> workspaceImport(String mode, List<int> zipBytes) async {
    final uri = _uri(
      ['v1', 'workspace', 'import'],
      {'mode': mode},
    );
    final response = await _send(
      'POST',
      uri,
      bodyBytes: zipBytes,
      extraHeaders: {'Content-Type': 'application/zip'},
      timeout: const Duration(minutes: 2),
    );
    _checkStatus(response);
    return jsonDecode(utf8.decode(response.bodyBytes)) as Map<String, dynamic>;
  }

  /// The caller's workspace export history (`GET /v1/workspace/exports`, 0.75.4).
  Future<List<dynamic>> workspaceExports() async {
    final json = await _request('GET', ['v1', 'workspace', 'exports']);
    return (json['exports'] as List<dynamic>?) ?? const [];
  }

  /// The caller's brief as text, or null when this server has no brief route
  /// (`POST /v1/brief/preview`, 0.70).
  Future<String?> briefPreview() async {
    final json = await _requestOptional('POST', ['v1', 'brief', 'preview']);
    if (json == null) {
      return null;
    }
    return alertText(json['text']);
  }

  /// This month's estimated model cost and the budget (`GET /v1/usage/costs`).
  Future<CostsReport> usageCosts() async {
    final json = await _request('GET', ['v1', 'usage', 'costs']);
    return CostsReport.fromJson(json);
  }

  /// Sets or clears (null) the monthly budget and returns the refreshed costs
  /// (`PUT /v1/usage/budget`).
  Future<CostsReport> setMonthlyBudget(double? usd) async {
    final json = await _request(
      'PUT',
      ['v1', 'usage', 'budget'],
      body: {'monthly_usd': usd},
    );
    return CostsReport.fromJson(json);
  }

  /// Sets plan prices per provider, null to clear one, and returns the
  /// refreshed costs (`PUT /v1/usage/plans`, 0.70).
  Future<CostsReport> setPlanPrices(
    Map<String, double?> monthlyByProvider,
  ) async {
    final json = await _request('PUT', [
      'v1',
      'usage',
      'plans',
    ], body: plansBody(monthlyByProvider));
    return CostsReport.fromJson(json);
  }

  /// The job search profile (`GET /v1/jobs/profile`, 0.70). A 404 means the
  /// server predates job search; the screen handles it.
  Future<JobProfile> jobsProfile() async {
    final json = await _request('GET', ['v1', 'jobs', 'profile']);
    return JobProfile.fromJson(json);
  }

  /// Watched job sources, read-only (`GET /v1/jobs/sources`, 0.70).
  Future<List<JobSource>> jobsSources() async {
    final json = await _request('GET', ['v1', 'jobs', 'sources']);
    return jobSourcesFrom(json);
  }

  /// Tracked applications (`GET /v1/jobs/applications`, 0.70).
  Future<List<JobApplication>> jobsApplications() async {
    final json = await _request('GET', ['v1', 'jobs', 'applications']);
    return jobApplicationsFrom(json);
  }

  /// Checks the sources now and returns the matches (`POST /v1/jobs/watch`).
  Future<JobWatchResult> jobsWatch() async {
    final json = await _request('POST', ['v1', 'jobs', 'watch']);
    return JobWatchResult.fromJson(json);
  }

  /// Files in a bot's chats: the ones its bots made and the member's uploads
  /// (`GET /v1/bots/{bot}/library`, 0.63). Bad rows are skipped.
  Future<List<BotLibraryItem>> botLibrary(String botId) async {
    _checkId(botId);
    final json = await _request('GET', ['v1', 'bots', botId, 'library']);
    return parseBotLibrary(json);
  }

  /// Member's cross-chat global Library (`GET /v1/library`, 0.74.8): every
  /// file made by bots across chats plus direct uploads, and OneDrive mirror
  /// status.
  Future<GlobalLibraryResponse> getGlobalLibrary() async {
    final json = await _request('GET', ['v1', 'library']);
    return GlobalLibraryResponse.fromJson(json);
  }

  /// Upload one file to the member's global Library (`POST /v1/library/upload`,
  /// raw bytes + `X-Filename` header). Enforces the 25 MiB mobile ceiling and
  /// returns the created item plus OneDrive mirror status.
  Future<LibraryUploadResponse> uploadToLibrary(
    String filename,
    List<int> bytes,
  ) async {
    final clean = safeUploadName(filename);
    if (clean.isEmpty) {
      throw ApiException(
        ApiErrorKind.validation,
        detail: 'Pick a file with a valid name.',
      );
    }
    if (bytes.isEmpty) {
      throw ApiException(
        ApiErrorKind.validation,
        detail: 'That file is empty.',
      );
    }
    if (bytes.length > 100 * 1024 * 1024) {
      throw ApiException(
        ApiErrorKind.validation,
        detail: 'Files must be 100 MiB or smaller.',
      );
    }
    final response = await _send(
      'POST',
      _uri(['v1', 'library', 'upload']),
      bodyBytes: bytes,
      extraHeaders: {
        'X-Filename': clean,
        'Content-Type': 'application/octet-stream',
      },
      timeout: const Duration(minutes: 2),
    );
    final json = _decode(response);
    return LibraryUploadResponse.fromJson(json);
  }

  /// Raw bytes of one bot-library item (0.74.9): generated items are
  /// artifacts addressed by their hash, uploaded items are attachments
  /// addressed by their id.
  Future<List<int>> libraryItemBytes(BotLibraryItem item) async {
    if (item.generated || item.isArtifactHash) {
      return artifactBytes(item.id);
    }
    return attachmentBytes(item.id);
  }

  /// Thumbnail bytes for one image library item (0.74.9). Tries
  /// `GET /v1/library/thumbnail?hash=...&w=320` first for hash-addressed
  /// items, then falls back to `GET /v1/artifacts/{hash}/preview` (`image_b64`),
  /// then to the full download. Null when the bytes are not a renderable
  /// image or the server has none. Best-effort: any API failure reads as
  /// "no thumbnail" and the caller shows the file icon instead.
  Future<List<int>?> libraryThumbnailBytes(BotLibraryItem item) async {
    if (!item.isImage) {
      return null;
    }
    try {
      if (item.isArtifactHash) {
        final thumbRes = await _send(
          'GET',
          _uri(['v1', 'library', 'thumbnail'], {'hash': item.id, 'w': '320'}),
          accept: 'image/*',
        );
        if (thumbRes.statusCode >= 200 &&
            thumbRes.statusCode < 300 &&
            thumbRes.bodyBytes.isNotEmpty &&
            thumbRes.bodyBytes.length <= _maxThumbnailBytes) {
          return thumbRes.bodyBytes;
        }
        final preview = await artifactPreview(item.id);
        final b64 = preview?.imageB64;
        if (b64 != null) {
          try {
            final bytes = base64Decode(b64);
            if (bytes.isNotEmpty) {
              return bytes;
            }
          } catch (_) {
            // Bad base64 from the server: fall through to the download.
          }
        }
      }
      final bytes = await libraryItemBytes(item);
      return bytes.length <= _maxThumbnailBytes ? bytes : null;
    } on ApiException {
      return null;
    }
  }

  /// Structured PPTX/XLSX preview (0.74.9):
  /// `GET /v1/library/preview-doc?hash=...&kind=pptx|xlsx` ->
  /// `{kind, slides: [{index, title, text}]}` or
  /// `{kind, sheets: [{name, rows: [[cell, ...]]}]}`.
  /// Null when the server has no such route yet (404) or no preview for
  /// the file; the caller shows "open the file instead". Only artifact
  /// hashes are accepted: uploaded items carry attachment ids, not hashes.
  Future<LibraryDocPreview?> libraryDocPreview(
    String hash,
    String kind,
  ) async {
    if (!validHash(hash)) {
      throw ApiException(
        ApiErrorKind.validation,
        detail: 'Invalid artifact hash.',
      );
    }
    if (kind != 'pptx' && kind != 'xlsx') {
      throw ApiException(
        ApiErrorKind.validation,
        detail: 'Document kind must be pptx or xlsx.',
      );
    }
    final response = await _send(
      'GET',
      _uri(['v1', 'library', 'preview-doc'], {'hash': hash, 'kind': kind}),
    );
    if (response.statusCode == 404) {
      return null;
    }
    final json = _decode(response);
    return LibraryDocPreview.fromJson(json);
  }

  /// Stored `turn.memory` events of one chat, oldest first (0.61), so a reply's
  /// memories show after the chat is reopened. Empty on servers without it.
  Future<List<ServerEvent>> conversationMemoryEvents(
    String conversationId, {
    int limit = 100,
  }) async {
    _checkId(conversationId);
    final json = await _requestOptional(
      'GET',
      ['v1', 'conversations', conversationId, 'activity'],
      query: {'limit': '$limit'},
    );
    final rows = json?['steps'];
    if (rows is! List) {
      return const [];
    }
    return [
      for (final row in rows.whereType<Map<String, dynamic>>())
        if (row['kind'] == 'turn.memory' &&
            row['payload'] is Map<String, dynamic>)
          ServerEvent(0, 'turn.memory', row['payload'] as Map<String, dynamic>),
    ];
  }

  Future<List<ConnectorStatus>> connectors() async {
    final json = await _request('GET', ['v1', 'connectors']);
    final list = json['connectors'];
    if (list is! List || list.length > 64) {
      throw ApiException(ApiErrorKind.invalidResponse);
    }
    try {
      return list
          .map((e) => ConnectorStatus.fromJson(e as Map<String, dynamic>))
          .toList();
    } catch (_) {
      throw ApiException(ApiErrorKind.invalidResponse);
    }
  }

  /// Configured AI providers and the caller's connected accounts with any
  /// cached quota snapshots (`GET /v1/providers`). Returns an empty list on
  /// older servers returning 404.
  Future<List<AiProviderSummary>> providers() async {
    final json = await _requestOptional('GET', ['v1', 'providers']);
    if (json == null) {
      return const [];
    }
    final list = json['providers'];
    if (list is! List) {
      throw ApiException(ApiErrorKind.invalidResponse);
    }
    try {
      return list
          .whereType<Map<String, dynamic>>()
          .map(AiProviderSummary.fromJson)
          .toList();
    } catch (_) {
      throw ApiException(ApiErrorKind.invalidResponse);
    }
  }

  /// Cached or refreshed quota snapshot for one provider account
  /// (`GET /v1/providers/{id}/accounts/{aid}/quota`). Returns null when no
  /// reading is available or the server returns 404.
  Future<ProviderQuotaSnapshot?> providerAccountQuota(
    String providerId,
    String accountId, {
    bool refresh = false,
  }) async {
    _checkId(providerId);
    _checkId(accountId);
    final json = await _requestOptional(
      'GET',
      ['v1', 'providers', providerId, 'accounts', accountId, 'quota'],
      query: refresh ? const {'refresh': '1'} : null,
    );
    if (json == null) {
      return null;
    }
    final raw = json['quota'];
    if (raw is! Map<String, dynamic>) {
      return null;
    }
    return ProviderQuotaSnapshot.fromJson(raw);
  }

  /// Per-user SMTP/IMAP mail status (`GET /v1/mail`, 0.74.1–0.74.2). Never
  /// returns the password. A 404 means the server predates mail, which
  /// reads as "not connected" instead of an error.
  Future<MailStatus> mailStatus() async {
    final json = await _requestOptional('GET', ['v1', 'mail']);
    if (json == null) {
      return const MailStatus(connected: false);
    }
    try {
      return MailStatus.fromJson(json);
    } catch (_) {
      throw ApiException(ApiErrorKind.invalidResponse);
    }
  }

  /// Saves per-user SMTP/IMAP credentials and runs the live SMTP + IMAP
  /// login tests (`POST /v1/mail/connect`). Validated locally first, so a
  /// plain-text remote host never leaves the phone.
  Future<MailConnectResponse> mailConnect(
    MailConnectRequest req, {
    bool isUpdate = false,
  }) async {
    final problem = validateMailConnect(req, isUpdate: isUpdate);
    if (problem != null) {
      throw ApiException(ApiErrorKind.validation, detail: problem);
    }
    final json = await _request(
      'POST',
      ['v1', 'mail', 'connect'],
      body: req.toJson(),
    );
    try {
      return MailConnectResponse.fromJson(json);
    } catch (_) {
      throw ApiException(ApiErrorKind.invalidResponse);
    }
  }

  /// Removes the saved per-user SMTP/IMAP credentials (`DELETE /v1/mail`).
  /// [account] names an extra mailbox (0.74.4); null removes the default one.
  Future<MailDisconnectResponse> mailDisconnect({String? account}) async {
    final a = account?.trim();
    final json = await _request(
      'DELETE',
      ['v1', 'mail'],
      query: (a != null && a.isNotEmpty) ? {'account': a} : null,
    );
    try {
      return MailDisconnectResponse.fromJson(json);
    } catch (_) {
      throw ApiException(ApiErrorKind.invalidResponse);
    }
  }

  /// Folder names of one connected mailbox (`GET /v1/mail/folders`).
  /// Returns `['INBOX']` when an older server returns 404.
  Future<List<String>> mailFolders({String? account}) async {
    final a = account?.trim();
    final json = await _requestOptional(
      'GET',
      ['v1', 'mail', 'folders'],
      query: (a != null && a.isNotEmpty) ? {'account': a} : null,
    );
    if (json == null) {
      return const ['INBOX'];
    }
    final list = json['folders'];
    if (list is! List) {
      throw ApiException(ApiErrorKind.invalidResponse);
    }
    return list.whereType<String>().toList();
  }

  /// Newest messages in [folder] (`GET /v1/mail/messages`).
  Future<List<MailMessageInfo>> mailMessages({
    String? account,
    String folder = 'INBOX',
    int limit = 25,
  }) async {
    final a = account?.trim();
    final f = folder.trim().isEmpty ? 'INBOX' : folder.trim();
    final json = await _request(
      'GET',
      ['v1', 'mail', 'messages'],
      query: {
        if (a != null && a.isNotEmpty) 'account': a,
        'folder': f,
        'limit': '${limit.clamp(1, 100)}',
      },
    );
    final list = json['messages'];
    if (list is! List) {
      throw ApiException(ApiErrorKind.invalidResponse);
    }
    return list
        .whereType<Map<String, dynamic>>()
        .map(MailMessageInfo.fromJson)
        .toList();
  }

  /// Full message by UID (`GET /v1/mail/messages/{uid}`).
  Future<MailMessageInfo> mailMessage({
    String? account,
    String folder = 'INBOX',
    required int uid,
  }) async {
    if (uid < 1) {
      throw ApiException(
        ApiErrorKind.validation,
        detail: 'Invalid message UID.',
      );
    }
    final a = account?.trim();
    final f = folder.trim().isEmpty ? 'INBOX' : folder.trim();
    final json = await _request(
      'GET',
      ['v1', 'mail', 'messages', '$uid'],
      query: {
        if (a != null && a.isNotEmpty) 'account': a,
        'folder': f,
      },
    );
    final raw = json['message'];
    if (raw is Map<String, dynamic>) {
      return MailMessageInfo.fromJson(raw);
    }
    if (json.containsKey('uid')) {
      return MailMessageInfo.fromJson(json);
    }
    throw ApiException(ApiErrorKind.invalidResponse);
  }

  /// Server-side IMAP search (`GET /v1/mail/search`).
  Future<List<MailMessageInfo>> mailSearch({
    String? account,
    String folder = 'INBOX',
    required String query,
    int limit = 25,
  }) async {
    final q = query.trim();
    if (q.isEmpty || q.runes.length > 256) {
      throw ApiException(
        ApiErrorKind.validation,
        detail: 'Enter a search query of 1–256 characters.',
      );
    }
    final a = account?.trim();
    final f = folder.trim().isEmpty ? 'INBOX' : folder.trim();
    final json = await _request(
      'GET',
      ['v1', 'mail', 'search'],
      query: {
        if (a != null && a.isNotEmpty) 'account': a,
        'folder': f,
        'q': q,
        'limit': '${limit.clamp(1, 100)}',
      },
    );
    final list = json['messages'] ?? json['hits'];
    if (list is! List) {
      throw ApiException(ApiErrorKind.invalidResponse);
    }
    return list
        .whereType<Map<String, dynamic>>()
        .map(MailMessageInfo.fromJson)
        .toList();
  }

  /// Updates `\Seen` and/or `\Flagged` on one message
  /// (`POST /v1/mail/messages/{uid}/flag`).
  Future<void> mailFlag({
    String? account,
    String folder = 'INBOX',
    required int uid,
    bool? seen,
    bool? flagged,
  }) async {
    if (uid < 1) {
      throw ApiException(
        ApiErrorKind.validation,
        detail: 'Invalid message UID.',
      );
    }
    if (seen == null && flagged == null) {
      throw ApiException(
        ApiErrorKind.validation,
        detail: 'Specify seen or flagged.',
      );
    }
    final a = account?.trim();
    final f = folder.trim().isEmpty ? 'INBOX' : folder.trim();
    await _request(
      'POST',
      ['v1', 'mail', 'messages', '$uid', 'flag'],
      body: {
        if (a != null && a.isNotEmpty) 'account': a,
        'folder': f,
        'seen': ?seen,
        'flagged': ?flagged,
      },
    );
  }

  /// Permanently deletes one message (`DELETE /v1/mail/messages/{uid}`).
  Future<void> mailDelete({
    String? account,
    String folder = 'INBOX',
    required int uid,
  }) async {
    if (uid < 1) {
      throw ApiException(
        ApiErrorKind.validation,
        detail: 'Invalid message UID.',
      );
    }
    final a = account?.trim();
    final f = folder.trim().isEmpty ? 'INBOX' : folder.trim();
    await _request(
      'DELETE',
      ['v1', 'mail', 'messages', '$uid'],
      query: {
        if (a != null && a.isNotEmpty) 'account': a,
        'folder': f,
      },
    );
  }

  /// Sends an email (`POST /v1/mail/send`).
  Future<void> mailSend({
    String? account,
    required List<String> to,
    List<String> cc = const [],
    List<String> bcc = const [],
    required String subject,
    required String body,
    List<String> artifactHashes = const [],
  }) async {
    final recipients =
        to.map((e) => e.trim()).where((e) => e.isNotEmpty).toList();
    if (recipients.isEmpty) {
      throw ApiException(
        ApiErrorKind.validation,
        detail: 'Enter at least one recipient.',
      );
    }
    final cleanSubject = subject.trim();
    if (cleanSubject.isEmpty && body.trim().isEmpty) {
      throw ApiException(
        ApiErrorKind.validation,
        detail: 'Enter a subject or message body.',
      );
    }
    if (artifactHashes.any((h) => !validHash(h))) {
      throw ApiException(
        ApiErrorKind.validation,
        detail: 'Invalid artifact hash.',
      );
    }
    final cleanCc = cc.map((e) => e.trim()).where((e) => e.isNotEmpty).toList();
    final cleanBcc =
        bcc.map((e) => e.trim()).where((e) => e.isNotEmpty).toList();
    final a = account?.trim();
    await _request(
      'POST',
      ['v1', 'mail', 'send'],
      body: {
        if (a != null && a.isNotEmpty) 'account': a,
        'to': recipients,
        if (cleanCc.isNotEmpty) 'cc': cleanCc,
        if (cleanBcc.isNotEmpty) 'bcc': cleanBcc,
        'subject': cleanSubject,
        'body': body,
        if (artifactHashes.isNotEmpty) 'artifact_hashes': artifactHashes,
      },
    );
  }

  /// `PUT /v1/mail/identity` & optional `PUT /v1/mail/signature`.
  Future<void> mailSetIdentity({
    String? account,
    String? fromName,
    String? from,
    String? replyTo,
    String? signature,
  }) async {
    final a = account?.trim();
    await _request(
      'PUT',
      ['v1', 'mail', 'identity'],
      body: {
        if (a != null && a.isNotEmpty) 'account': a,
        'from_name': ?fromName,
        'from': ?from,
        'reply_to': ?replyTo,
      },
    );
    if (signature != null) {
      await _request(
        'PUT',
        ['v1', 'mail', 'signature'],
        body: {
          if (a != null && a.isNotEmpty) 'account': a,
          'signature': signature,
        },
      );
    }
  }

  /// `POST /v1/mail/test`.
  Future<void> mailTest({String? account, String? to}) async {
    final a = account?.trim();
    final t = to?.trim();
    await _request(
      'POST',
      ['v1', 'mail', 'test'],
      body: {
        if (a != null && a.isNotEmpty) 'account': a,
        if (t != null && t.isNotEmpty) 'to': t,
      },
    );
  }

  /// `GET /v1/mail/deliverability`.
  Future<MailDeliverabilityReport> mailDeliverability({String? account}) async {
    final a = account?.trim();
    final json = await _request(
      'GET',
      ['v1', 'mail', 'deliverability'],
      query: a != null && a.isNotEmpty ? {'account': a} : null,
    );
    return MailDeliverabilityReport.fromJson(json);
  }

  /// `POST /v1/mail/deliverability/check`.
  Future<MailDeliverabilityCheck> mailDeliverabilityCheck({
    String? account,
    required String subject,
    required String body,
  }) async {
    final a = account?.trim();
    final json = await _request(
      'POST',
      ['v1', 'mail', 'deliverability', 'check'],
      body: {
        if (a != null && a.isNotEmpty) 'account': a,
        'subject': subject,
        'body': body,
      },
    );
    return MailDeliverabilityCheck.fromJson(json);
  }

  /// `POST /v1/mail/messages/{uid}/move`.
  Future<void> mailMove({
    String? account,
    String folder = 'INBOX',
    required int uid,
    required String destination,
  }) async {
    final a = account?.trim();
    await _request(
      'POST',
      ['v1', 'mail', 'messages', '$uid', 'move'],
      query: {
        if (a != null && a.isNotEmpty) 'account': a,
        'folder': folder,
      },
      body: {'destination': destination},
    );
  }

  /// `POST /v1/mail/messages/{uid}/snooze`.
  Future<void> mailSnooze({
    String? account,
    String folder = 'INBOX',
    required int uid,
    required String until,
  }) async {
    final a = account?.trim();
    await _request(
      'POST',
      ['v1', 'mail', 'messages', '$uid', 'snooze'],
      query: {
        if (a != null && a.isNotEmpty) 'account': a,
        'folder': folder,
      },
      body: {'until': until},
    );
  }

  /// `POST /v1/mail/schedule`.
  Future<String?> mailSchedule({
    String? account,
    required List<String> to,
    List<String> cc = const [],
    List<String> bcc = const [],
    required String subject,
    required String body,
    List<String> artifactHashes = const [],
    required String sendAt,
  }) async {
    final a = account?.trim();
    final cleanCc = cc.map((e) => e.trim()).where((e) => e.isNotEmpty).toList();
    final cleanBcc =
        bcc.map((e) => e.trim()).where((e) => e.isNotEmpty).toList();
    final json = await _request(
      'POST',
      ['v1', 'mail', 'schedule'],
      body: {
        if (a != null && a.isNotEmpty) 'account': a,
        'to': to.map((e) => e.trim()).where((e) => e.isNotEmpty).toList(),
        if (cleanCc.isNotEmpty) 'cc': cleanCc,
        if (cleanBcc.isNotEmpty) 'bcc': cleanBcc,
        'subject': subject.trim(),
        'body': body,
        if (artifactHashes.isNotEmpty) 'artifact_hashes': artifactHashes,
        'send_at': sendAt,
      },
    );
    return json['id'] as String?;
  }

  /// `DELETE /v1/mail/scheduled/{id}`.
  Future<void> mailCancelScheduled(String id) async {
    _checkId(id);
    await _request('DELETE', ['v1', 'mail', 'scheduled', id]);
  }

  /// `POST /v1/mail/messages/{uid}/unsubscribe`.
  Future<void> mailUnsubscribe({
    String? account,
    String folder = 'INBOX',
    required int uid,
  }) async {
    final a = account?.trim();
    await _request(
      'POST',
      ['v1', 'mail', 'messages', '$uid', 'unsubscribe'],
      query: {
        if (a != null && a.isNotEmpty) 'account': a,
        'folder': folder,
      },
    );
  }

  /// Saves an attachment from a message into the member's Library
  /// (`POST /v1/mail/messages/{uid}/attachments/{index}/save-to-library`).
  Future<MailSavedAttachment> mailSaveAttachmentToLibrary({
    String? account,
    String folder = 'INBOX',
    required int uid,
    int index = 0,
  }) async {
    if (uid < 1 || index < 0) {
      throw ApiException(
        ApiErrorKind.validation,
        detail: 'Invalid message or attachment index.',
      );
    }
    final a = account?.trim();
    final f = folder.trim().isEmpty ? 'INBOX' : folder.trim();
    final query = {
      if (a != null && a.isNotEmpty) 'account': a,
      'folder': f,
    };
    final json = await _request(
      'POST',
      ['v1', 'mail', 'messages', '$uid', 'attachments', '$index', 'save-to-library'],
      query: query,
      body: query,
    );
    return MailSavedAttachment.fromJson(json);
  }

  /// Server events after [after] (`GET /v1/events`, Server-Sent Events). With
  /// no cursor the stream starts at the newest event (`after=latest`): current
  /// state comes from the normal loads, not from replaying retained history.
  ///
  /// [onOpen] runs once the server answers 200, before any event, so callers
  /// can show the link as up even on a quiet stream. The stream errors with a
  /// transport failure when nothing, not even a keep-alive, arrives for
  /// [idleTimeout]; the caller reconnects from the last id it saw. A 401 is
  /// asked once more, then signs the session out like any other call.
  Stream<ServerEvent> events({
    int after = 0,
    void Function()? onOpen,
    Duration idleTimeout = eventIdleTimeout,
  }) async* {
    Future<http.StreamedResponse> open() async {
      final req =
          http.Request(
              'GET',
              _uri(
                ['v1', 'events'],
                {'after': after > 0 ? '$after' : 'latest', 'limit': '100'},
              ),
            )
            ..followRedirects = false
            ..headers.addAll({
              'Authorization': 'Bearer $_token',
              'Accept': 'text/event-stream',
            });
      try {
        return await _http.send(req).timeout(const Duration(seconds: 20));
      } catch (_) {
        throw ApiException(ApiErrorKind.transport);
      }
    }

    var res = await open();
    if (res.statusCode == 401) {
      await res.stream.drain<void>().catchError((_) {});
      await Future<void>.delayed(_reverifyDelay);
      res = await open();
    }
    if (res.statusCode == 401) {
      _onUnauthorized?.call();
      throw ApiException(ApiErrorKind.http, statusCode: 401);
    }
    if (res.statusCode != 200) {
      throw ApiException(
        ApiErrorKind.http,
        statusCode: res.statusCode,
        retryAfter: parseRetryAfter(res.headers['retry-after']),
      );
    }
    onOpen?.call();
    final parser = SseParser();
    try {
      final watched = res.stream.timeout(
        idleTimeout,
        onTimeout: (sink) {
          sink.addError(ApiException(ApiErrorKind.transport));
          sink.close();
        },
      );
      await for (final chunk in watched.transform(utf8.decoder)) {
        for (final frame in parser.feed(chunk)) {
          final e = ServerEvent.fromFrame(frame);
          if (e != null) {
            yield e;
          }
        }
      }
    } on http.ClientException {
      throw ApiException(ApiErrorKind.transport);
    }
  }

  void _checkStatus(http.Response response) {
    if (response.statusCode == 401) {
      _onUnauthorized?.call();
      throw ApiException(ApiErrorKind.http, statusCode: 401);
    }
    if (response.statusCode < 200 || response.statusCode >= 300) {
      throw ApiException(
        ApiErrorKind.http,
        statusCode: response.statusCode,
        detail: serverErrorText(response.statusCode, response.bodyBytes),
      );
    }
  }

  Map<String, dynamic> _decode(http.Response response) {
    _checkStatus(response);
    final bytes = response.bodyBytes;
    if (bytes.length > _maxResponseBytes) {
      throw ApiException(ApiErrorKind.tooLarge);
    }
    if (bytes.isEmpty) {
      return <String, dynamic>{};
    }
    try {
      final v = jsonDecode(utf8.decode(bytes));
      if (v is Map<String, dynamic>) {
        return v;
      }
    } catch (_) {}
    throw ApiException(ApiErrorKind.invalidResponse);
  }

  Future<List<ApprovalItem>> approvalsPlaceholder() async => approvals();
  Future<TaskInfo> task(String id) async {
    _checkId(id);
    final json = await _request('GET', ['v1', 'tasks', id]);
    final task = _checkTask(
      TaskInfo.fromJson(json['task'] as Map<String, dynamic>),
    );
    if (task.id != id) {
      throw ApiException(ApiErrorKind.invalidResponse);
    }
    return task;
  }

  Future<List<ApprovalItem>> approvals() async {
    final json = await _request('GET', ['v1', 'approvals']);
    final list = json['approvals'] as List<dynamic>? ?? [];
    if (list.length > 100) {
      throw ApiException(ApiErrorKind.invalidResponse);
    }
    final items = list
        .map((e) => ApprovalItem.fromJson(e as Map<String, dynamic>))
        .toList();
    for (final a in items) {
      if (!validId(a.id) || !validId(a.actionId)) {
        throw ApiException(ApiErrorKind.invalidResponse);
      }
      if (a.tool.isEmpty ||
          a.tool.length > 128 ||
          a.summary.runes.length > 4000 ||
          a.expiresAt.length > 64) {
        throw ApiException(ApiErrorKind.invalidResponse);
      }
    }
    return items;
  }

  Future<void> decideApproval(String id, ApprovalDecision decision) async {
    _checkId(id);
    await _request(
      'POST',
      ['v1', 'approvals', id, 'decide'],
      body: {'decision': decision.apiValue},
    );
  }

  // ------------------------------------------- WebAuthn passkey step-up --
  // (0.75.6) Critical approvals for a member with a registered passkey must
  // be confirmed with a WebAuthn assertion instead of a single tap.

  /// Begin passkey registration; returns the creation options JSON.
  Future<Map<String, dynamic>> webauthnRegisterOptions() async =>
      await _request(
        'POST',
        ['v1', 'webauthn', 'register', 'options'],
        body: const {},
      );

  /// Complete passkey registration with the authenticator's response.
  Future<Map<String, dynamic>> webauthnRegisterVerify(
    Map<String, dynamic> credential,
    String name,
  ) async =>
      await _request(
        'POST',
        ['v1', 'webauthn', 'register', 'verify'],
        body: {'credential': credential, 'name': name},
      );

  /// List the acting user's registered passkeys.
  Future<List<WebAuthnCredential>> webauthnCredentials() async {
    final json = await _request('GET', ['v1', 'webauthn', 'credentials']);
    final list = json['credentials'] as List<dynamic>? ?? [];
    if (list.length > 50) {
      throw ApiException(ApiErrorKind.invalidResponse);
    }
    return list
        .map((e) => WebAuthnCredential.fromJson(e as Map<String, dynamic>))
        .toList();
  }

  /// Remove one of the acting user's passkeys.
  Future<void> webauthnDeleteCredential(String id) async {
    _checkId(id);
    await _request('DELETE', ['v1', 'webauthn', 'credentials', id]);
  }

  /// Begin an assertion ceremony; returns the request options JSON. When
  /// [approvalId] is set the challenge is bound to that approval.
  Future<Map<String, dynamic>> webauthnAssertOptions({String? approvalId}) async =>
      await _request(
        'POST',
        ['v1', 'webauthn', 'assert', 'options'],
        body: {'approval_id': approvalId},
      );

  /// Verify a standalone assertion (proof of possession).
  Future<Map<String, dynamic>> webauthnAssertVerify(
    Map<String, dynamic> credential,
  ) async =>
      await _request(
        'POST',
        ['v1', 'webauthn', 'assert', 'verify'],
        body: {'credential': credential},
      );

  /// Confirm a Critical approval with a WebAuthn assertion bound to it.
  Future<Map<String, dynamic>> webauthnConfirmApproval(
    String id,
    Map<String, dynamic> credential,
  ) async {
    _checkId(id);
    return await _request(
      'POST',
      ['v1', 'approvals', id, 'webauthn-confirm'],
      body: {'credential': credential},
    );
  }

  /// Personal tasks (`GET /v1/tasks`). Returns `supported: false` on 404.
  Future<TasksResponse> tasks({String? status}) async {
    final query = <String, String>{};
    if (status != null && status.isNotEmpty) {
      query['status'] = status;
    }
    final response = await _send(
      'GET',
      _uri(['v1', 'tasks'], query.isEmpty ? null : query),
    );
    if (response.statusCode == 404) {
      return const TasksResponse(supported: false);
    }
    return TasksResponse.fromJson(_decode(response));
  }

  Future<PersonalTask> createTask({
    required String title,
    String? notes,
    String? status,
    String? due,
  }) async {
    final body = <String, dynamic>{'title': title};
    if (notes != null && notes.isNotEmpty) {
      body['notes'] = notes;
    }
    if (status != null && status.isNotEmpty) {
      body['status'] = status;
    }
    if (due != null && due.isNotEmpty) {
      body['due'] = due;
    }
    final json = await _request('POST', ['v1', 'tasks'], body: body);
    return PersonalTask.fromJson(json['task'] as Map<String, dynamic>);
  }

  Future<PersonalTask> updateTask(
    String id, {
    String? title,
    String? notes,
    String? status,
    String? due,
    bool clearDue = false,
  }) async {
    _checkId(id);
    final body = <String, dynamic>{};
    if (title != null) body['title'] = title;
    if (notes != null) body['notes'] = notes;
    if (status != null) body['status'] = status;
    if (clearDue) {
      body['due'] = null;
    } else if (due != null) {
      body['due'] = due;
    }
    final json = await _request('PATCH', ['v1', 'tasks', id], body: body);
    return PersonalTask.fromJson(json['task'] as Map<String, dynamic>);
  }

  Future<void> deleteTask(String id) async {
    _checkId(id);
    await _request('DELETE', ['v1', 'tasks', id]);
  }

  Future<void> syncTasksRun() async {
    await _request('POST', ['v1', 'tasks', 'sync', 'run']);
  }

  Future<CalendarEventsResult> calendarEventsWithWarnings({
    String? from,
    String? to,
  }) async {
    final query = <String, String>{};
    if (from != null && from.isNotEmpty) query['from'] = from;
    if (to != null && to.isNotEmpty) query['to'] = to;
    final response = await _send(
      'GET',
      _uri(['v1', 'tasks', 'calendar'], query.isEmpty ? null : query),
    );
    if (response.statusCode == 404) {
      return const CalendarEventsResult();
    }
    final json = _decode(response);
    return CalendarEventsResult.fromJson(json);
  }

  Future<List<CalendarEventItem>> calendarEvents({
    String? from,
    String? to,
  }) async {
    return (await calendarEventsWithWarnings(from: from, to: to)).events;
  }

  /// Scaffolds a disabled specialist. An empty [tools] list is sent as-is;
  /// the server then writes an empty tool set rather than its default.
  Future<CreatedBot> createBot(
    String id,
    String description,
    List<String> tools,
    List<String> skills,
  ) async {
    if (!validBotId(id)) {
      throw ApiException(
        ApiErrorKind.validation,
        detail: 'Bot id must be a lowercase slug of at most 32 characters, and cannot be main or a Windows device name.',
      );
    }
    if (!validBotDescription(description)) {
      throw ApiException(
        ApiErrorKind.validation,
        detail: 'Description must be at most 2,000 characters, without control characters.',
      );
    }
    try {
      validateToolList(tools);
    } on ValidationException catch (e) {
      throw ApiException(ApiErrorKind.validation, detail: e.message);
    }
    if (skills.length > 16) {
      throw ApiException(
        ApiErrorKind.validation,
        detail: 'Enter at most 16 skill ids.',
      );
    }
    final seenSkills = <String>{};
    for (final skill in skills) {
      if (!validSkillId(skill)) {
        throw ApiException(
          ApiErrorKind.validation,
          detail: 'Skill ids are lowercase slugs such as ask.',
        );
      }
      if (!seenSkills.add(skill)) {
        throw ApiException(
          ApiErrorKind.validation,
          detail: 'Each skill id can be listed once.',
        );
      }
    }
    final json = await _request(
      'POST',
      ['v1', 'bots'],
      body: {
        'id': id,
        'description': description,
        'tools': tools,
        'skills': skills,
      },
    );
    return _checkCreatedBot(json, id);
  }

  Future<CreatedConversation> createConversation(
    ConversationKind kind,
    String slug,
    String? parentId,
  ) async {
    if (!validSlug(slug)) {
      throw ApiException(
        ApiErrorKind.validation,
        detail: 'Slug must be a lowercase slug of at most 32 characters.',
      );
    }
    final parent = (parentId == null || parentId.isEmpty) ? null : parentId;
    try {
      validateConversationParent(kind, parent);
    } on ValidationException catch (e) {
      throw ApiException(ApiErrorKind.validation, detail: e.message);
    }
    final json = await _request(
      'POST',
      ['v1', 'conversations'],
      body: {'kind': kind.apiValue, 'slug': slug, 'parent_id': ?parent},
    );
    return _checkCreatedConversation(json, kind, slug, parent);
  }

  /// Registers a skill pack on disk. A blank [body] is omitted; the server
  /// writes a stub and does not echo the markdown.
  Future<CreatedSkill> createSkill(
    String id,
    String description,
    String? body,
  ) async {
    if (!validNewSkillId(id)) {
      throw ApiException(
        ApiErrorKind.validation,
        detail: 'Skill id must be a lowercase slug of at most 64 characters, and cannot be a Windows device name.',
      );
    }
    final summary = description.trim();
    if (!validSkillDescription(summary)) {
      throw ApiException(
        ApiErrorKind.validation,
        detail: 'Description must be one line of at most 500 characters, without quotes or backslashes.',
      );
    }
    final markdown = body?.trim();
    final text = (markdown == null || markdown.isEmpty) ? null : markdown;
    if (text != null && !validSkillBody(text)) {
      throw ApiException(
        ApiErrorKind.validation,
        detail: 'Body must be markdown of at most 96,000 bytes, without control characters.',
      );
    }
    final json = await _request(
      'POST',
      ['v1', 'skills'],
      body: {'id': id, 'description': summary, 'body': ?text},
    );
    return _checkCreatedSkill(json, id);
  }

  Future<Map<String, dynamic>?> _requestOptional(
    String method,
    List<String> segments, {
    Map<String, String>? query,
    Map<String, dynamic>? body,
  }) async {
    try {
      return await _request(method, segments, query: query, body: body);
    } on ApiException catch (e) {
      if (e.kind == ApiErrorKind.http && e.statusCode == 404) {
        return null;
      }
      rethrow;
    }
  }

  // ---- v0.75.5 computer control, bot health, storage health, catalog ----

  /// The live computer control session, from `GET /v1/local/status`. Null when
  /// there is none, or the server predates it (404 or no `computer` key).
  Future<ComputerSession?> computerSession({DateTime? now}) async {
    final json = await _requestOptional('GET', ['v1', 'local', 'status']);
    return json == null
        ? null
        : ComputerSession.fromStatus(json, now ?? DateTime.now());
  }

  /// `POST /v1/local/computer/stop`. False when the server had nothing to stop.
  Future<bool> stopComputer() async {
    final json = await _request('POST', ['v1', 'local', 'computer', 'stop']);
    final stopped = json['stopped'];
    if (stopped is! bool) {
      throw ApiException(ApiErrorKind.invalidResponse);
    }
    return stopped;
  }

  /// `GET /v1/bots/health` for 7 or 30 days. Null on an older server.
  Future<List<BotHealth>?> botHealth({int days = 7}) async {
    final json = await _requestOptional(
      'GET',
      ['v1', 'bots', 'health'],
      query: {'days': days <= 7 ? '7' : '30'},
    );
    return json == null ? null : _rows(json['bots'], BotHealth.fromJson);
  }

  /// `GET /v1/ops/storage`. Null when the server predates it, or the account
  /// is not the owner (403), so the card stays hidden.
  Future<StorageHealth?> storageHealth() async {
    try {
      final json = await _requestOptional('GET', ['v1', 'ops', 'storage']);
      return json == null ? null : StorageHealth.fromJson(json);
    } on ApiException catch (e) {
      if (e.statusCode == 403) {
        return null;
      }
      rethrow;
    }
  }

  /// `POST /v1/ops/backup-now` (owner only). Runs in the background.
  Future<void> backupNow() async {
    await _request('POST', ['v1', 'ops', 'backup-now']);
  }

  /// `GET /v1/bots/catalog`. Null on an older server.
  Future<List<CatalogBot>?> botCatalog() async {
    final json = await _requestOptional('GET', ['v1', 'bots', 'catalog']);
    return json == null ? null : _rows(json['bots'], CatalogBot.fromJson);
  }

  /// `POST /v1/bots/catalog/{name}/install`.
  Future<void> installCatalogBot(String id) async {
    _checkId(id);
    await _request('POST', ['v1', 'bots', 'catalog', id, 'install']);
  }

  List<T> _rows<T>(Object? raw, T Function(Map<String, dynamic>) parse) {
    if (raw is! List || raw.length > 200) {
      throw ApiException(ApiErrorKind.invalidResponse);
    }
    try {
      return [for (final row in raw) parse(row as Map<String, dynamic>)];
    } catch (_) {
      throw ApiException(ApiErrorKind.invalidResponse);
    }
  }

  /// Routines, monitoring sources and active plans (0.29 Wave A / C5 read-only).
  /// Each leg treats HTTP 404 as unsupported instead of failing the bundle.
  Future<WorkflowsSnapshot> workflowsSnapshot() async {
    var snapshot = const WorkflowsSnapshot();
    final routinesJson = await _requestOptional('GET', ['v1', 'routines']);
    if (routinesJson != null) {
      final rows = parseRoutines(routinesJson);
      if (rows == null) {
        throw ApiException(ApiErrorKind.invalidResponse);
      }
      snapshot = WorkflowsSnapshot(
        routines: rows,
        sources: snapshot.sources,
        active: snapshot.active,
        routinesSupported: true,
        sourcesSupported: snapshot.sourcesSupported,
        activeSupported: snapshot.activeSupported,
      );
    }
    final sourcesJson = await _requestOptional('GET', [
      'v1',
      'monitoring',
      'sources',
    ]);
    if (sourcesJson != null) {
      final rows = parseSources(sourcesJson);
      if (rows == null) {
        throw ApiException(ApiErrorKind.invalidResponse);
      }
      snapshot = WorkflowsSnapshot(
        routines: snapshot.routines,
        sources: rows,
        active: snapshot.active,
        routinesSupported: snapshot.routinesSupported,
        sourcesSupported: true,
        activeSupported: snapshot.activeSupported,
      );
    }
    final activeJson = await _requestOptional('GET', [
      'v1',
      'workflows',
      'active',
    ]);
    if (activeJson != null) {
      final rows = parseActiveWorkflows(activeJson);
      if (rows == null) {
        throw ApiException(ApiErrorKind.invalidResponse);
      }
      snapshot = WorkflowsSnapshot(
        routines: snapshot.routines,
        sources: snapshot.sources,
        active: rows,
        routinesSupported: snapshot.routinesSupported,
        sourcesSupported: snapshot.sourcesSupported,
        activeSupported: true,
      );
    }
    return snapshot;
  }

  /// `GET /v1/pipelines` (0.75.4): list the member's routine pipelines.
  Future<List<PipelineInfo>> listPipelines() async {
    final json = await _request('GET', ['v1', 'pipelines']);
    final rows = parsePipelines(json);
    if (rows == null) {
      throw ApiException(ApiErrorKind.invalidResponse);
    }
    return rows;
  }

  /// `POST /v1/pipelines/{id}/run` (0.75.4): trigger a pipeline run.
  Future<Map<String, dynamic>> runPipeline(String id, {int? fromStep}) async {
    _checkId(id);
    return _request(
      'POST',
      ['v1', 'pipelines', id, 'run'],
      body: fromStep != null ? {'from_step': fromStep} : const {},
    );
  }

  /// `GET /v1/pipelines/{id}/runs` (0.75.4): list run history for a pipeline.
  Future<List<PipelineRunInfo>> listPipelineRuns(String id) async {
    _checkId(id);
    final json = await _request('GET', ['v1', 'pipelines', id, 'runs']);
    final rows = parsePipelineRuns(json);
    if (rows == null) {
      throw ApiException(ApiErrorKind.invalidResponse);
    }
    return rows;
  }

  /// `DELETE /v1/pipelines/{id}` (0.75.4): delete a pipeline.
  Future<void> deletePipeline(String id) async {
    _checkId(id);
    await _request('DELETE', ['v1', 'pipelines', id]);
  }

  /// Redacted tool and approval timeline for one conversation (Wave A5).
  /// Returns null when the server does not expose `/v1/traces` yet.
  Future<ConversationTracePage?> conversationTraces(
    String conversationId, {
    int limit = 100,
  }) async {
    _checkId(conversationId);
    if (limit < 1 || limit > 500) {
      throw ApiException(
        ApiErrorKind.validation,
        detail: 'Trace limit must be 1–500.',
      );
    }
    final json = await _requestOptional(
      'GET',
      ['v1', 'traces'],
      query: {'conversation_id': conversationId, 'limit': '$limit'},
    );
    if (json == null) {
      return null;
    }
    try {
      return parseTraces(json);
    } catch (_) {
      throw ApiException(ApiErrorKind.invalidResponse);
    }
  }

  /// On-disk skill summaries. Bodies are not part of this response.
  Future<List<SkillSummary>> listSkills() async {
    final json = await _request('GET', ['v1', 'skills']);
    try {
      final list = json['skills'];
      if (list is! List || list.length > maxSkillList) {
        throw ApiException(ApiErrorKind.invalidResponse);
      }
      final skills = <SkillSummary>[];
      final seen = <String>{};
      for (final entry in list) {
        if (entry is! Map<String, dynamic>) {
          throw ApiException(ApiErrorKind.invalidResponse);
        }
        final skill = SkillSummary.fromJson(entry);
        if (!validSkillId(skill.id) || !seen.add(skill.id)) {
          throw ApiException(ApiErrorKind.invalidResponse);
        }
        if (!_boundedSkillLabel(skill.name) ||
            skill.description.runes.length > 2000 ||
            skill.description.runes.any(_isControlRune)) {
          throw ApiException(ApiErrorKind.invalidResponse);
        }
        final pack = skill.pack;
        if (pack != null && !validSkillId(pack)) {
          throw ApiException(ApiErrorKind.invalidResponse);
        }
        skills.add(skill);
      }
      return skills;
    } on ApiException {
      rethrow;
    } catch (_) {
      throw ApiException(ApiErrorKind.invalidResponse);
    }
  }

  /// Paginated message history (`GET /v1/conversations/{id}/messages`).
  Future<({List<ChatMessage> messages, bool hasMore})> historyPage(
    String conversationId, {
    int limit = 100,
    String? before,
  }) async {
    _checkId(conversationId);
    final query = <String, String>{'limit': '${limit.clamp(1, 200)}'};
    if (before != null && before.isNotEmpty) {
      query['before'] = before;
    }
    final json = await _request(
      'GET',
      ['v1', 'conversations', conversationId, 'messages'],
      query: query,
    );
    final list = json['messages'] as List<dynamic>? ?? [];
    return (
      messages: list
          .whereType<Map<String, dynamic>>()
          .map(ChatMessage.fromJson)
          .toList(),
      hasMore: json['has_more'] as bool? ?? false,
    );
  }

  /// `PUT /v1/conversations/{id}/thinking` — set conversation thinking level.
  Future<String?> setThinking(
    String conversationId,
    String? level, {
    String? bot,
  }) async {
    _checkId(conversationId);
    final body = <String, dynamic>{
      'level': (level == null || level.isEmpty) ? null : level,
      if (bot != null && bot.isNotEmpty) 'bot': bot,
    };
    final json = await _request(
      'PUT',
      ['v1', 'conversations', conversationId, 'thinking'],
      body: body,
    );
    final t = json['thinking'];
    if (t is Map<String, dynamic>) {
      return t['level'] as String?;
    }
    return null;
  }

  /// `GET /v1/conversations/{id}/cards` — interactive cards (`ask_user`, `request_secret`).
  Future<List<ChatCard>> conversationCards(String conversationId) async {
    _checkId(conversationId);
    final json = await _request(
      'GET',
      ['v1', 'conversations', conversationId, 'cards'],
    );
    final list = json['cards'] as List<dynamic>? ?? [];
    return list
        .whereType<Map<String, dynamic>>()
        .map(ChatCard.fromJson)
        .toList();
  }

  /// `POST /v1/cards/{id}/answer`.
  Future<ChatCard?> answerCard(String cardId, String answer) async {
    _checkId(cardId);
    final json = await _request(
      'POST',
      ['v1', 'cards', cardId, 'answer'],
      body: {'answer': answer},
    );
    final raw = json['card'];
    return raw is Map<String, dynamic> ? ChatCard.fromJson(raw) : null;
  }

  /// `POST /v1/cards/{id}/decline`.
  Future<ChatCard?> declineCard(String cardId) async {
    _checkId(cardId);
    final json = await _request(
      'POST',
      ['v1', 'cards', cardId, 'decline'],
      body: const <String, dynamic>{},
    );
    final raw = json['card'];
    return raw is Map<String, dynamic> ? ChatCard.fromJson(raw) : null;
  }

  /// `POST /v1/cards/{id}/secret` — never logs the secret value.
  Future<ChatCard?> submitSecretCard(String cardId, String value) async {
    _checkId(cardId);
    final json = await _request(
      'POST',
      ['v1', 'cards', cardId, 'secret'],
      body: {'value': value},
    );
    final raw = json['card'];
    return raw is Map<String, dynamic> ? ChatCard.fromJson(raw) : null;
  }

  /// `GET /v1/conversations/{id}/pins`.
  Future<List<ChatMessage>> listPins(String conversationId) async {
    _checkId(conversationId);
    final json = await _request(
      'GET',
      ['v1', 'conversations', conversationId, 'pins'],
    );
    final list = json['pins'] as List<dynamic>? ?? [];
    return list
        .whereType<Map<String, dynamic>>()
        .map(ChatMessage.fromJson)
        .toList();
  }

  /// `POST /v1/conversations/{id}/pins`.
  Future<bool> pinMessage(String conversationId, String messageId) async {
    _checkId(conversationId);
    final json = await _request(
      'POST',
      ['v1', 'conversations', conversationId, 'pins'],
      body: {'message_id': messageId},
    );
    return json['pinned'] as bool? ?? true;
  }

  /// `DELETE /v1/conversations/{id}/pins/{message_id}`.
  Future<bool> unpinMessage(String conversationId, String messageId) async {
    _checkId(conversationId);
    final json = await _request(
      'DELETE',
      ['v1', 'conversations', conversationId, 'pins', messageId],
    );
    return json['removed'] as bool? ?? true;
  }

  /// `POST /v1/conversations/{id}/branch`.
  Future<ConversationSummary?> branchConversation(
    String conversationId,
    String messageId,
  ) async {
    _checkId(conversationId);
    final json = await _request(
      'POST',
      ['v1', 'conversations', conversationId, 'branch'],
      body: {'message_id': messageId},
    );
    final raw = json['conversation'];
    return raw is Map<String, dynamic>
        ? ConversationSummary.fromJson(raw)
        : null;
  }

  /// `GET /v1/handoffs`.
  Future<List<HandoffEntry>> listHandoffs({String? conversationId}) async {
    if (conversationId != null && conversationId.isNotEmpty) {
      _checkId(conversationId);
    }
    final json = await _request(
      'GET',
      ['v1', 'handoffs'],
      query: conversationId != null && conversationId.isNotEmpty
          ? {'conversation_id': conversationId}
          : null,
    );
    final list = json['handoffs'] as List<dynamic>? ?? [];
    return list
        .whereType<Map<String, dynamic>>()
        .map(HandoffEntry.fromJson)
        .toList();
  }

  /// `POST /v1/handoffs/{id}/retry`.
  Future<void> retryHandoff(String id) async {
    _checkId(id);
    await _request('POST', ['v1', 'handoffs', id, 'retry']);
  }

  /// `POST /v1/handoffs/{id}/cancel`.
  Future<void> cancelHandoff(String id) async {
    _checkId(id);
    await _request('POST', ['v1', 'handoffs', id, 'cancel']);
  }

  /// `POST /v1/conversations/{id}/continue`.
  Future<String?> continueConversation(String conversationId) async {
    _checkId(conversationId);
    final json = await _request(
      'POST',
      ['v1', 'conversations', conversationId, 'continue'],
    );
    return json['task_id'] as String?;
  }

  /// `GET /v1/conversations/{id}/auto-approve`.
  Future<bool> getAutoApprove(String conversationId) async {
    _checkId(conversationId);
    final json = await _request(
      'GET',
      ['v1', 'conversations', conversationId, 'auto-approve'],
    );
    return json['enabled'] as bool? ?? false;
  }

  /// `PUT /v1/conversations/{id}/auto-approve`.
  Future<bool> setAutoApprove(String conversationId, bool enabled) async {
    _checkId(conversationId);
    final json = await _request(
      'PUT',
      ['v1', 'conversations', conversationId, 'auto-approve'],
      body: {'enabled': enabled},
    );
    return json['enabled'] as bool? ?? enabled;
  }

  /// `GET /v1/artifacts/{hash}/preview-pdf` (0.74.40): returns PDF bytes, or
  /// null on 404.
  Future<List<int>?> artifactPreviewPdf(String hash) async {
    if (!validHash(hash)) {
      throw ApiException(
        ApiErrorKind.validation,
        detail: 'Invalid artifact hash.',
      );
    }
    final response = await _send(
      'GET',
      _uri(['v1', 'artifacts', hash, 'preview-pdf']),
      timeout: const Duration(seconds: 45),
    );
    if (response.statusCode == 404) {
      return null;
    }
    if (response.statusCode == 200) {
      return response.bodyBytes;
    }
    _decode(response);
    return null;
  }

  /// `GET /v1/browser/sessions` (0.74.38).
  Future<List<BrowserSessionInfo>> browserSessions() async {
    final json = await _request('GET', ['v1', 'browser', 'sessions']);
    final list = json['sessions'] as List<dynamic>? ?? [];
    return list
        .whereType<Map<String, dynamic>>()
        .map(BrowserSessionInfo.fromJson)
        .toList();
  }

  /// `GET /v1/browser/social/status`.
  Future<List<BrowserSocialStatus>> browserSocialStatus() async {
    final response = await _send(
      'GET',
      _uri(['v1', 'browser', 'social', 'status']),
    );
    if (response.statusCode == 404) {
      return const [];
    }
    final json = _decode(response);
    final list = (json['accounts'] ?? json['platforms'] ?? json['social'])
            as List<dynamic>? ??
        [];
    return list
        .whereType<Map<String, dynamic>>()
        .map(BrowserSocialStatus.fromJson)
        .toList();
  }

  /// `POST /v1/browser/social/open`.
  Future<BrowserSessionInfo?> browserSocialOpen(String platform) async {
    final json = await _request(
      'POST',
      ['v1', 'browser', 'social', 'open'],
      body: {'platform': platform},
    );
    final raw = json['session'];
    return raw is Map<String, dynamic>
        ? BrowserSessionInfo.fromJson(raw)
        : null;
  }

  /// `POST /v1/browser/sessions/{id}/takeover`.
  Future<void> browserSessionTakeover(String sessionId) async {
    _checkId(sessionId);
    await _request('POST', ['v1', 'browser', 'sessions', sessionId, 'takeover']);
  }

  /// `POST /v1/browser/sessions/{id}/handback`.
  Future<void> browserSessionHandback(String sessionId) async {
    _checkId(sessionId);
    await _request('POST', ['v1', 'browser', 'sessions', sessionId, 'handback']);
  }

  /// `POST /v1/browser/sessions/{id}/input`.
  Future<void> browserSessionInput(
    String sessionId,
    Map<String, dynamic> input,
  ) async {
    _checkId(sessionId);
    await _request(
      'POST',
      ['v1', 'browser', 'sessions', sessionId, 'input'],
      body: input,
    );
  }

  /// `GET /v1/browser/sessions/{id}/screenshot` -> raw PNG/JPEG bytes.
  Future<List<int>?> browserSessionScreenshot(String sessionId) async {
    _checkId(sessionId);
    final response = await _send(
      'GET',
      _uri(['v1', 'browser', 'sessions', sessionId, 'screenshot']),
    );
    if (response.statusCode == 404) return null;
    if (response.statusCode == 200) return response.bodyBytes;
    _decode(response);
    return null;
  }

  /// `GET /v1/browser/sessions/{id}/frames` -> SSE stream of base64 JPEG frames.
  Stream<ServerEvent> browserSessionFrames(String sessionId) async* {
    _checkId(sessionId);
    final request = http.Request(
      'GET',
      _uri(['v1', 'browser', 'sessions', sessionId, 'frames']),
    )..headers.addAll({
        'Authorization': 'Bearer $_token',
        'Accept': 'text/event-stream',
      });
    final response = await _http.send(request);
    if (response.statusCode == 401) {
      _onUnauthorized?.call();
      throw ApiException(ApiErrorKind.http, statusCode: 401);
    }
    if (response.statusCode >= 400) {
      throw ApiException(ApiErrorKind.http, statusCode: response.statusCode);
    }
    final parser = SseParser();
    await for (final chunk in response.stream.transform(utf8.decoder)) {
      for (final frame in parser.feed(chunk)) {
        final e = ServerEvent.fromFrame(frame);
        if (e != null) {
          yield e;
        }
      }
    }
  }

  /// `POST /v1/browser/sessions/{id}/tabs/{tab}/switch`.
  Future<void> browserSessionTabSwitch(String sessionId, String tabId) async {
    _checkId(sessionId);
    await _request(
      'POST',
      ['v1', 'browser', 'sessions', sessionId, 'tabs', tabId, 'switch'],
    );
  }

  /// `POST /v1/browser/sessions/{id}/open`.
  Future<void> browserSessionOpenUrl(String sessionId, String url) async {
    _checkId(sessionId);
    await _request(
      'POST',
      ['v1', 'browser', 'sessions', sessionId, 'open'],
      body: {'url': url},
    );
  }

  /// `POST /v1/browser/sessions/{id}/dialog`.
  Future<void> browserSessionDialog(
    String sessionId, {
    required bool accept,
    String? promptText,
  }) async {
    _checkId(sessionId);
    await _request(
      'POST',
      ['v1', 'browser', 'sessions', sessionId, 'dialog'],
      body: {
        'accept': accept,
        if (promptText != null && promptText.isNotEmpty) 'prompt_text': promptText,
      },
    );
  }

  // ---- v0.75.2 unified command center & 0.75.0/0.75.1 parity routes ----

  /// `GET /v1/overview`: unified UID-scoped governance & automation counts.
  /// Returns null on older servers answering 404.
  Future<OverviewSummary?> overview() async {
    final json = await _requestOptional('GET', ['v1', 'overview']);
    if (json == null) {
      return null;
    }
    return OverviewSummary.fromJson(json);
  }

  /// `GET /v1/boundaries`.
  Future<List<BoundaryRule>> listBoundaries() async {
    final json = await _request('GET', ['v1', 'boundaries']);
    final rows = json['boundaries'];
    if (rows is! List) {
      throw ApiException(ApiErrorKind.invalidResponse);
    }
    return rows
        .whereType<Map<String, dynamic>>()
        .map(BoundaryRule.fromJson)
        .toList();
  }

  /// `POST /v1/boundaries`.
  Future<BoundaryRule> createBoundary(BoundaryRuleInput input) async {
    final json = await _request('POST', ['v1', 'boundaries'], body: input.toJson());
    final raw = json['boundary'];
    if (raw is! Map<String, dynamic>) {
      throw ApiException(ApiErrorKind.invalidResponse);
    }
    return BoundaryRule.fromJson(raw);
  }

  /// `PUT /v1/boundaries/{id}`.
  Future<BoundaryRule> updateBoundary(String id, BoundaryRuleInput input) async {
    _checkId(id);
    final json =
        await _request('PUT', ['v1', 'boundaries', id], body: input.toJson());
    final raw = json['boundary'];
    if (raw is! Map<String, dynamic>) {
      throw ApiException(ApiErrorKind.invalidResponse);
    }
    return BoundaryRule.fromJson(raw);
  }

  /// `DELETE /v1/boundaries/{id}`.
  Future<void> deleteBoundary(String id) async {
    _checkId(id);
    await _request('DELETE', ['v1', 'boundaries', id]);
  }

  /// `POST /v1/boundaries/dry-run`.
  Future<BoundaryDryRunReport> dryRunBoundary(
    BoundaryRuleInput input, {
    int limit = 200,
  }) async {
    final body = {
      ...input.toJson(),
      'limit': limit.clamp(1, 500),
    };
    final json = await _request('POST', ['v1', 'boundaries', 'dry-run'], body: body);
    return BoundaryDryRunReport.fromJson(json);
  }

  // -------------------------------------------------------------------------
  // Governance profiles (0.75.6, Pillar 3)
  // -------------------------------------------------------------------------

  /// `GET /v1/governance/profiles`.
  Future<List<GovernanceProfileRecord>> listGovernanceProfiles() async {
    final json = await _request('GET', ['v1', 'governance', 'profiles']);
    final rows = json['profiles'];
    if (rows is! List) {
      throw ApiException(ApiErrorKind.invalidResponse);
    }
    return rows
        .whereType<Map<String, dynamic>>()
        .map(GovernanceProfileRecord.fromJson)
        .toList();
  }

  /// `POST /v1/governance/profiles` — create from current governance state.
  Future<GovernanceProfileRecord> createGovernanceProfileFromCurrent({
    required String name,
    String description = '',
  }) async {
    final json = await _request(
      'POST',
      ['v1', 'governance', 'profiles'],
      body: {
        'name': name,
        'description': description,
        'from_current': true,
      },
    );
    final raw = json['profile'];
    if (raw is! Map<String, dynamic>) {
      throw ApiException(ApiErrorKind.invalidResponse);
    }
    return GovernanceProfileRecord.fromJson(raw);
  }

  /// `GET /v1/governance/profiles/{id}` — get one profile with its TOML.
  Future<GovernanceProfileDetail> getGovernanceProfile(String id) async {
    _checkId(id);
    final json =
        await _request('GET', ['v1', 'governance', 'profiles', id]);
    final raw = json['profile'];
    if (raw is! Map<String, dynamic>) {
      throw ApiException(ApiErrorKind.invalidResponse);
    }
    return GovernanceProfileDetail.fromJson(raw);
  }

  /// `PUT /v1/governance/profiles/{id}` — update a profile.
  Future<GovernanceProfileRecord> updateGovernanceProfile(
    String id, {
    required String name,
    String description = '',
    required String toml,
  }) async {
    _checkId(id);
    final json = await _request(
      'PUT',
      ['v1', 'governance', 'profiles', id],
      body: {
        'name': name,
        'description': description,
        'toml': toml,
      },
    );
    final raw = json['profile'];
    if (raw is! Map<String, dynamic>) {
      throw ApiException(ApiErrorKind.invalidResponse);
    }
    return GovernanceProfileRecord.fromJson(raw);
  }

  /// `DELETE /v1/governance/profiles/{id}`.
  Future<void> deleteGovernanceProfile(String id) async {
    _checkId(id);
    await _request('DELETE', ['v1', 'governance', 'profiles', id]);
  }

  /// `POST /v1/governance/profiles/{id}/apply?dry_run=...`.
  Future<GovernanceApplyReport> applyGovernanceProfile(
    String id, {
    bool dryRun = true,
  }) async {
    _checkId(id);
    final json = await _request(
      'POST',
      ['v1', 'governance', 'profiles', id, 'apply'],
      query: {'dry_run': dryRun ? 'true' : 'false'},
    );
    return GovernanceApplyReport.fromJson(json);
  }

  /// `POST /v1/governance/export-current` — export current state as TOML.
  Future<GovernanceExportCurrent> exportCurrentGovernance() async {
    final json =
        await _request('POST', ['v1', 'governance', 'export-current']);
    return GovernanceExportCurrent.fromJson(json);
  }

  /// `POST /v1/governance/import` — import TOML as a new profile.
  Future<GovernanceProfileRecord> importGovernanceProfile({
    required String name,
    String description = '',
    required String toml,
  }) async {
    final json = await _request(
      'POST',
      ['v1', 'governance', 'import'],
      body: {
        'name': name,
        'description': description,
        'toml': toml,
      },
    );
    final raw = json['profile'];
    if (raw is! Map<String, dynamic>) {
      throw ApiException(ApiErrorKind.invalidResponse);
    }
    return GovernanceProfileRecord.fromJson(raw);
  }

  /// `GET /v1/skills/proposals?status=...`.
  Future<List<SkillProposal>> listSkillProposals({
    String status = 'pending',
  }) async {
    final json = await _request(
      'GET',
      ['v1', 'skills', 'proposals'],
      query: {'status': status},
    );
    final rows = json['proposals'];
    if (rows is! List) {
      throw ApiException(ApiErrorKind.invalidResponse);
    }
    return rows
        .whereType<Map<String, dynamic>>()
        .map(SkillProposal.fromJson)
        .toList();
  }

  /// `POST /v1/skills/proposals/{id}/approve`.
  Future<SkillProposal> approveSkillProposal(
    String id, {
    String? description,
    String? body,
  }) async {
    _checkId(id);
    final payload = <String, dynamic>{
      'description': ?description,
      'body': ?body,
    };
    final json = await _request(
      'POST',
      ['v1', 'skills', 'proposals', id, 'approve'],
      body: payload,
    );
    final raw = json['proposal'];
    if (raw is! Map<String, dynamic>) {
      throw ApiException(ApiErrorKind.invalidResponse);
    }
    return SkillProposal.fromJson(raw);
  }

  /// `POST /v1/skills/proposals/{id}/reject`.
  Future<SkillProposal> rejectSkillProposal(String id) async {
    _checkId(id);
    final json = await _request(
      'POST',
      ['v1', 'skills', 'proposals', id, 'reject'],
      body: const {},
    );
    final raw = json['proposal'];
    if (raw is! Map<String, dynamic>) {
      throw ApiException(ApiErrorKind.invalidResponse);
    }
    return SkillProposal.fromJson(raw);
  }

  Map<String, String> _auditQueryMap({
    int? limit,
    String? event,
    String? tool,
    String? query,
  }) {
    final params = <String, String>{};
    if (limit != null) {
      params['limit'] = '${limit.clamp(1, 2000)}';
    }
    if (event != null && event.trim().isNotEmpty) {
      params['event'] = event.trim();
    }
    if (tool != null && tool.trim().isNotEmpty) {
      params['tool'] = tool.trim();
    }
    if (query != null && query.trim().isNotEmpty) {
      params['q'] = query.trim();
    }
    return params;
  }

  /// `GET /v1/audit` with optional category & text filters.
  Future<List<AuditEntryRecord>> listAudit({
    int limit = 100,
    String? event,
    String? tool,
    String? query,
  }) async {
    final json = await _request(
      'GET',
      ['v1', 'audit'],
      query: _auditQueryMap(
        limit: limit.clamp(1, 500),
        event: event,
        tool: tool,
        query: query,
      ),
    );
    final rows = json['audit'];
    if (rows is! List) {
      throw ApiException(ApiErrorKind.invalidResponse);
    }
    return rows
        .whereType<Map<String, dynamic>>()
        .map(AuditEntryRecord.fromJson)
        .toList();
  }

  /// `GET /v1/audit/export.csv`: streams formula-safe UTF-8 CSV bytes.
  Future<List<int>> exportAuditCsv({
    int limit = 500,
    String? event,
    String? tool,
    String? query,
  }) async {
    final uri = _uri(
      ['v1', 'audit', 'export.csv'],
      _auditQueryMap(
        limit: limit.clamp(1, 2000),
        event: event,
        tool: tool,
        query: query,
      ),
    );
    var response = await _send('GET', uri, accept: 'text/csv');
    if (response.statusCode == 401) {
      await Future<void>.delayed(_reverifyDelay);
      response = await _send('GET', uri, accept: 'text/csv');
    }
    if (response.statusCode == 401) {
      _onUnauthorized?.call();
      throw ApiException(ApiErrorKind.http, statusCode: 401);
    }
    _checkStatus(response);
    if (response.bodyBytes.length > _maxResponseBytes * 5) {
      throw ApiException(ApiErrorKind.tooLarge);
    }
    return response.bodyBytes;
  }

  void _checkRoutineName(String name) {
    if (name.isEmpty ||
        name.runes.length > 128 ||
        name.runes.any(_isControlRune)) {
      throw ApiException(
        ApiErrorKind.validation,
        detail: 'Routine name is invalid.',
      );
    }
  }

  /// `PUT /v1/routines/{name}`: create, edit, pause, or resume a routine.
  Future<Routine> putRoutine(String name, Map<String, dynamic> body) async {
    _checkRoutineName(name);
    final json = await _request('PUT', ['v1', 'routines', name], body: body);
    final raw = json['routine'];
    final parsed = raw is Map<String, dynamic> ? Routine.fromJson(raw) : null;
    if (parsed == null) {
      throw ApiException(ApiErrorKind.invalidResponse);
    }
    return parsed;
  }

  /// `DELETE /v1/routines/{name}`.
  Future<void> deleteRoutine(String name) async {
    _checkRoutineName(name);
    await _request('DELETE', ['v1', 'routines', name]);
  }

  /// `POST /v1/routines/{name}/run`.
  Future<void> runRoutine(String name) async {
    _checkRoutineName(name);
    await _request('POST', ['v1', 'routines', name, 'run'], body: const {});
  }

  /// `GET /v1/routines/{name}/runs`.
  Future<List<RoutineRun>> listRoutineRuns(String name) async {
    _checkRoutineName(name);
    final json = await _request('GET', ['v1', 'routines', name, 'runs']);
    return parseRoutineRuns(json);
  }

  void _checkCustomSlug(String slug) {
    if (!RegExp(r'^[a-z][a-z0-9_-]{1,39}$').hasMatch(slug)) {
      throw ApiException(
        ApiErrorKind.validation,
        detail:
            'Use 2-40 lowercase letters, digits, hyphens, or underscores starting with a letter.',
      );
    }
  }

  /// `GET /v1/python/status`.
  Future<PythonWorkspaceStatus> pythonStatus() async {
    final json = await _request('GET', ['v1', 'python', 'status']);
    return PythonWorkspaceStatus.fromJson(json);
  }

  /// `POST /v1/python/install`.
  Future<PythonWorkspaceStatus> installPythonPackages(
    List<String> packages,
  ) async {
    final json = await _request(
      'POST',
      ['v1', 'python', 'install'],
      body: {'packages': packages},
    );
    final raw = json['status'];
    if (raw is! Map<String, dynamic>) {
      throw ApiException(ApiErrorKind.invalidResponse);
    }
    return PythonWorkspaceStatus.fromJson(raw);
  }

  /// `GET /v1/custom-tools`.
  Future<List<CustomTool>> listCustomTools() async {
    final json = await _request('GET', ['v1', 'custom-tools']);
    final rows = json['tools'];
    if (rows is! List) {
      throw ApiException(ApiErrorKind.invalidResponse);
    }
    return rows
        .whereType<Map<String, dynamic>>()
        .map(CustomTool.fromJson)
        .toList();
  }

  /// `PUT /v1/custom-tools/{slug}`.
  Future<CustomTool> upsertCustomTool(
    String slug,
    Map<String, dynamic> body,
  ) async {
    _checkCustomSlug(slug);
    final json = await _request('PUT', ['v1', 'custom-tools', slug], body: body);
    final raw = json['tool'];
    if (raw is! Map<String, dynamic>) {
      throw ApiException(ApiErrorKind.invalidResponse);
    }
    return CustomTool.fromJson(raw);
  }

  /// `DELETE /v1/custom-tools/{slug}`.
  Future<void> deleteCustomTool(String slug) async {
    _checkCustomSlug(slug);
    await _request('DELETE', ['v1', 'custom-tools', slug]);
  }

  /// `POST /v1/custom-tools/{slug}/test`.
  Future<CustomToolTestResult> testCustomTool(
    String slug,
    Map<String, dynamic> args,
  ) async {
    _checkCustomSlug(slug);
    final json = await _request(
      'POST',
      ['v1', 'custom-tools', slug, 'test'],
      body: {'args': args},
    );
    return CustomToolTestResult.fromJson(json);
  }

  /// `GET /v1/marketplace/custom`.
  Future<List<CustomMcpServer>> listCustomMcpServers() async {
    final json = await _request('GET', ['v1', 'marketplace', 'custom']);
    final rows = json['servers'];
    if (rows is! List) {
      throw ApiException(ApiErrorKind.invalidResponse);
    }
    return rows
        .whereType<Map<String, dynamic>>()
        .map(CustomMcpServer.fromJson)
        .toList();
  }

  /// `POST /v1/marketplace/custom`.
  Future<CustomMcpServer> upsertCustomMcpServer(
    Map<String, dynamic> body,
  ) async {
    final json = await _request('POST', ['v1', 'marketplace', 'custom'], body: body);
    final raw = json['server'];
    if (raw is! Map<String, dynamic>) {
      throw ApiException(ApiErrorKind.invalidResponse);
    }
    return CustomMcpServer.fromJson(raw);
  }

  /// `DELETE /v1/marketplace/custom/{slug}`.
  Future<void> deleteCustomMcpServer(String slug) async {
    _checkCustomSlug(slug);
    await _request('DELETE', ['v1', 'marketplace', 'custom', slug]);
  }

  // ---- v0.75.6 MCP tool-schema integrity (Pillar 4) ----

  /// `GET /v1/marketplace/integrity`: every pinned tool schema with its
  /// status. Null when the server predates integrity pins (404), so the
  /// screen shows a "not supported" note instead of an error.
  Future<List<IntegrityPin>?> marketplaceIntegrity() async {
    final json = await _requestOptional(
      'GET',
      ['v1', 'marketplace', 'integrity'],
    );
    if (json == null) return null;
    try {
      return parseIntegrityPins(json, 'pins');
    } catch (_) {
      throw ApiException(ApiErrorKind.invalidResponse);
    }
  }

  /// `GET /v1/marketplace/integrity/changes`: only the pins whose schema
  /// changed and still need an accept/block decision. Null on older servers.
  Future<List<IntegrityPin>?> marketplaceIntegrityChanges() async {
    final json = await _requestOptional(
      'GET',
      ['v1', 'marketplace', 'integrity', 'changes'],
    );
    if (json == null) return null;
    try {
      return parseIntegrityPins(json, 'changes');
    } catch (_) {
      throw ApiException(ApiErrorKind.invalidResponse);
    }
  }

  /// `POST /v1/marketplace/integrity/{id}/accept`: re-pin to the last seen
  /// hash, marking the change as reviewed.
  Future<void> acceptIntegrityChange(String id) async {
    _checkId(id);
    await _request(
      'POST',
      ['v1', 'marketplace', 'integrity', id, 'accept'],
      body: const {},
    );
  }

  /// `POST /v1/marketplace/integrity/{id}/block`: the tool stops being
  /// callable until it is unblocked.
  Future<void> blockIntegrityPin(String id) async {
    _checkId(id);
    await _request(
      'POST',
      ['v1', 'marketplace', 'integrity', id, 'block'],
      body: const {},
    );
  }

  /// `POST /v1/marketplace/integrity/{id}/unblock`: back to `pinned`.
  Future<void> unblockIntegrityPin(String id) async {
    _checkId(id);
    await _request(
      'POST',
      ['v1', 'marketplace', 'integrity', id, 'unblock'],
      body: const {},
    );
  }

  /// `POST /v1/automation/freeze` (`0.75.3`).
  Future<AutomationFreezeState> freezeAutomation({String? reason}) async {
    final json = await _request(
      'POST',
      ['v1', 'automation', 'freeze'],
      body: {
        if (reason != null && reason.trim().isNotEmpty) 'reason': reason.trim(),
      },
    );
    final raw = json['automation'];
    if (raw is! Map<String, dynamic>) {
      throw ApiException(ApiErrorKind.invalidResponse);
    }
    return AutomationFreezeState.fromJson(raw);
  }

  /// `POST /v1/automation/thaw` (`0.75.3`).
  Future<AutomationFreezeState> thawAutomation() async {
    final json = await _request('POST', ['v1', 'automation', 'thaw']);
    final raw = json['automation'];
    if (raw is! Map<String, dynamic>) {
      throw ApiException(ApiErrorKind.invalidResponse);
    }
    return AutomationFreezeState.fromJson(raw);
  }

  /// `GET /v1/evals` (`0.75.3`).
  Future<List<SafetyEvalCase>> listSafetyEvals() async {
    final json = await _request('GET', ['v1', 'evals']);
    final rows = json['cases'];
    if (rows is! List) {
      throw ApiException(ApiErrorKind.invalidResponse);
    }
    return rows
        .whereType<Map<String, dynamic>>()
        .map(SafetyEvalCase.fromJson)
        .toList();
  }

  /// `POST /v1/evals` (`0.75.3`).
  Future<SafetyEvalCase> createSafetyEval(SafetyEvalInput input) async {
    final json = await _request('POST', ['v1', 'evals'], body: input.toJson());
    final raw = json['case'];
    if (raw is! Map<String, dynamic>) {
      throw ApiException(ApiErrorKind.invalidResponse);
    }
    return SafetyEvalCase.fromJson(raw);
  }

  /// `PUT /v1/evals/{id}` (`0.75.3`).
  Future<SafetyEvalCase> updateSafetyEval(
    String id,
    SafetyEvalInput input,
  ) async {
    _checkId(id);
    final json =
        await _request('PUT', ['v1', 'evals', id], body: input.toJson());
    final raw = json['case'];
    if (raw is! Map<String, dynamic>) {
      throw ApiException(ApiErrorKind.invalidResponse);
    }
    return SafetyEvalCase.fromJson(raw);
  }

  /// `DELETE /v1/evals/{id}` (`0.75.3`).
  Future<void> deleteSafetyEval(String id) async {
    _checkId(id);
    await _request('DELETE', ['v1', 'evals', id]);
  }

  /// `POST /v1/evals/run` (`0.75.3`).
  Future<SafetyEvalSuiteReport> runSafetyEvals({List<String>? ids}) async {
    final json = await _request(
      'POST',
      ['v1', 'evals', 'run'],
      body: ids == null ? null : {'ids': ids},
    );
    return SafetyEvalSuiteReport.fromJson(json);
  }

  /// `GET /v1/triage` (Pillar 3, `0.75.4`): unified cross-channel triage feed,
  /// sorted by urgency then deadline.
  Future<TriageFeed> listTriage() async {
    final json = await _request('GET', ['v1', 'triage']);
    return TriageFeed.fromJson(json);
  }

  /// `POST /v1/triage/{id}/snooze` (Pillar 3, `0.75.4`): hide an item until it
  /// wakes. Returns the updated item.
  Future<TriageItem> snoozeTriageItem(
    String id, {
    int durationSeconds = 3600,
  }) async {
    _checkId(id);
    final json = await _request(
      'POST',
      ['v1', 'triage', id, 'snooze'],
      body: {'duration_seconds': durationSeconds},
    );
    final raw = json['item'];
    if (raw is! Map<String, dynamic>) {
      throw ApiException(ApiErrorKind.invalidResponse);
    }
    return TriageItem.fromJson(raw);
  }

  /// `POST /v1/triage/{id}/archive` (Pillar 3, `0.75.4`): remove an item from
  /// the active lane. Returns the updated item.
  Future<TriageItem> archiveTriageItem(String id) async {
    _checkId(id);
    final json = await _request(
      'POST',
      ['v1', 'triage', id, 'archive'],
      body: const {},
    );
    final raw = json['item'];
    if (raw is! Map<String, dynamic>) {
      throw ApiException(ApiErrorKind.invalidResponse);
    }
    return TriageItem.fromJson(raw);
  }

  /// `GET /v1/triage/trackers` (Pillar 3, `0.75.4`): active wait-for-reply
  /// trackers.
  Future<List<WaitReplyTracker>> listTriageTrackers() async {
    final json = await _request('GET', ['v1', 'triage', 'trackers']);
    final rows = json['trackers'];
    if (rows is! List) {
      throw ApiException(ApiErrorKind.invalidResponse);
    }
    return rows
        .whereType<Map<String, dynamic>>()
        .map(WaitReplyTracker.fromJson)
        .toList();
  }

  /// `GET /v1/standing-grants` (`0.75.3`).
  Future<List<StandingGrant>> listStandingGrants({int limit = 100}) async {
    final json = await _request(
      'GET',
      ['v1', 'standing-grants'],
      query: {'limit': '${limit.clamp(1, 500)}'},
    );
    final rows = json['grants'];
    if (rows is! List) {
      throw ApiException(ApiErrorKind.invalidResponse);
    }
    return rows
        .whereType<Map<String, dynamic>>()
        .map(StandingGrant.fromJson)
        .toList();
  }

  /// `DELETE /v1/standing-grants/{id}` (`0.75.3`).
  Future<void> revokeStandingGrant(String id) async {
    _checkId(id);
    await _request('DELETE', ['v1', 'standing-grants', id]);
  }

  /// `GET /v1/prompts` (`0.75.3`).
  Future<List<PromptTemplate>> listPrompts() async {
    final json = await _request('GET', ['v1', 'prompts']);
    final rows = json['prompts'];
    if (rows is! List) {
      throw ApiException(ApiErrorKind.invalidResponse);
    }
    return rows
        .whereType<Map<String, dynamic>>()
        .map(PromptTemplate.fromJson)
        .toList();
  }

  /// `POST /v1/prompts` (`0.75.3`).
  Future<PromptTemplate> upsertPrompt({
    required String slash,
    required String title,
    required String body,
    String? botName,
  }) async {
    final json = await _request(
      'POST',
      ['v1', 'prompts'],
      body: {
        'slash': slash.trim(),
        'title': title.trim(),
        'body': body.trim(),
        if (botName != null && botName.trim().isNotEmpty)
          'bot_name': botName.trim(),
      },
    );
    final raw = json['prompt'];
    if (raw is! Map<String, dynamic>) {
      throw ApiException(ApiErrorKind.invalidResponse);
    }
    return PromptTemplate.fromJson(raw);
  }

  /// `DELETE /v1/prompts/{slash}` (`0.75.3`).
  Future<void> deletePrompt(String slash) async {
    _checkId(slash);
    await _request('DELETE', ['v1', 'prompts', slash]);
  }

  /// `GET /v1/memories` (`0.75.3`).
  Future<List<MemoryRecord>> listMemories({
    String? status,
    String? query,
    String? scope,
    int limit = 100,
  }) async {
    final q = <String, String>{'limit': '${limit.clamp(1, 200)}'};
    if (status != null && status.isNotEmpty) q['status'] = status;
    if (query != null && query.trim().isNotEmpty) q['q'] = query.trim();
    if (scope != null && scope.isNotEmpty) q['scope'] = scope;
    final json = await _request('GET', ['v1', 'memories'], query: q);
    final rows = json['memories'];
    if (rows is! List) {
      throw ApiException(ApiErrorKind.invalidResponse);
    }
    return rows
        .whereType<Map<String, dynamic>>()
        .map(MemoryRecord.fromJson)
        .toList();
  }

  /// `POST /v1/memories` (`0.75.3`).
  Future<MemoryRecord> addMemory({
    required String kind,
    required String content,
  }) async {
    final json = await _request(
      'POST',
      ['v1', 'memories'],
      body: {'kind': kind.trim(), 'content': content.trim()},
    );
    final raw = json['memory'];
    if (raw is! Map<String, dynamic>) {
      throw ApiException(ApiErrorKind.invalidResponse);
    }
    return MemoryRecord.fromJson(raw);
  }

  /// `DELETE /v1/memories/{id}` (`0.75.3`).
  Future<void> deleteMemory(String id) async {
    _checkId(id);
    await _request('DELETE', ['v1', 'memories', id]);
  }

  /// `GET /v1/memory/review` (`0.75.3`).
  Future<List<MemoryReviewCandidate>> listMemoryReview() async {
    final json = await _request('GET', ['v1', 'memory', 'review']);
    final rows = json['candidates'];
    if (rows is! List) {
      throw ApiException(ApiErrorKind.invalidResponse);
    }
    return rows
        .whereType<Map<String, dynamic>>()
        .map(MemoryReviewCandidate.fromJson)
        .toList();
  }

  /// `POST /v1/memory/review/{id}` (`0.75.3`): `action` is `keep`, `delete`,
  /// or `merge_into:<id>`.
  Future<void> applyMemoryReview(String id, String action) async {
    _checkId(id);
    await _request(
      'POST',
      ['v1', 'memory', 'review', id],
      body: {'action': action.trim()},
    );
  }

  /// `GET /v1/settings/turn-limits` (`0.75.3`).
  Future<TurnLimitsConfig> getTurnLimits() async {
    final json = await _request('GET', ['v1', 'settings', 'turn-limits']);
    return TurnLimitsConfig.fromJson(json);
  }

  /// `PUT /v1/settings/turn-limits` (`0.75.3`).
  Future<TurnLimitsConfig> updateTurnLimits({
    required int maxToolCallsPerTurn,
    required int maxToolRounds,
  }) async {
    final json = await _request(
      'PUT',
      ['v1', 'settings', 'turn-limits'],
      body: {
        'max_tool_calls_per_turn': maxToolCallsPerTurn,
        'max_tool_rounds': maxToolRounds,
      },
    );
    return TurnLimitsConfig.fromJson(json);
  }

  /// `DELETE /v1/settings/turn-limits` (`0.75.3`).
  Future<TurnLimitsConfig> resetTurnLimits() async {
    final json = await _request('DELETE', ['v1', 'settings', 'turn-limits']);
    return TurnLimitsConfig.fromJson(json);
  }

  /// `GET /v1/conversations/{id}/export?format=md|json` (`0.75.3`).
  Future<List<int>> exportConversation(
    String conversationId, {
    required String format,
  }) async {
    final fmt = format == 'json' ? 'json' : 'md';
    final uri = _uri(
      ['v1', 'conversations', conversationId, 'export'],
      {'format': fmt},
    );
    var response = await _send(
      'GET',
      uri,
      accept: fmt == 'json' ? 'application/json' : 'text/markdown',
    );
    if (response.statusCode == 401) {
      await Future<void>.delayed(_reverifyDelay);
      response = await _send(
        'GET',
        uri,
        accept: fmt == 'json' ? 'application/json' : 'text/markdown',
      );
    }
    if (response.statusCode == 401) {
      _onUnauthorized?.call();
      throw ApiException(ApiErrorKind.http, statusCode: 401);
    }
    _checkStatus(response);
    if (response.bodyBytes.length > _maxResponseBytes * 5) {
      throw ApiException(ApiErrorKind.tooLarge);
    }
    return response.bodyBytes;
  }

  // ---- v0.75.4 document collections & verifiable citations (Pillar 2) ----

  /// `GET /v1/collections`: the user's document collections. Null when the
  /// server predates collections (404), so screens hide the feature instead
  /// of showing an error.
  Future<List<DocCollection>?> collections() async {
    final json = await _requestOptional('GET', ['v1', 'collections']);
    if (json == null) {
      return null;
    }
    try {
      return parseCollections(json);
    } catch (_) {
      throw ApiException(ApiErrorKind.invalidResponse);
    }
  }

  /// `GET /v1/documents`: the user's indexed RAG documents. Empty on older
  /// servers answering 404; used to match Library items to collections by
  /// content hash.
  Future<List<IndexedDocument>> documents() async {
    final json = await _requestOptional('GET', ['v1', 'documents']);
    if (json == null) {
      return const [];
    }
    try {
      return parseIndexedDocuments(json);
    } catch (_) {
      throw ApiException(ApiErrorKind.invalidResponse);
    }
  }

  /// `GET /v1/collections/{id}/documents`: the members of one collection.
  /// Empty when the collection or the route does not exist (404).
  Future<List<CollectionMember>> collectionDocuments(String collectionId) async {
    _checkId(collectionId);
    final json = await _requestOptional(
      'GET',
      ['v1', 'collections', collectionId, 'documents'],
    );
    if (json == null) {
      return const [];
    }
    try {
      return parseCollectionMembers(json);
    } catch (_) {
      throw ApiException(ApiErrorKind.invalidResponse);
    }
  }

  /// `GET /v1/bots/{bot_name}/collections`: every collection assigned to the
  /// bot (0.75.4; moved off `/v1/collections/{id}/bots/{bot_name}` in 0.75.6 —
  /// the collection id in that path was never used to filter). [botName] is
  /// the bot id slug as the fleet knows it (e.g. `main`). Empty on 404.
  Future<List<BotCollectionAssignment>> botCollectionAssignments(
    String botName,
  ) async {
    _checkId(botName);
    final json = await _requestOptional(
      'GET',
      ['v1', 'bots', botName, 'collections'],
    );
    if (json == null) {
      return const [];
    }
    try {
      return parseBotCollectionAssignments(json);
    } catch (_) {
      throw ApiException(ApiErrorKind.invalidResponse);
    }
  }

  /// `PUT /v1/collections/{id}/bots/{bot_name}` with `{"strict": bool}`:
  /// assign a collection to a bot, or update the strict flag of an existing
  /// assignment.
  Future<BotCollectionAssignment> assignBotCollection(
    String collectionId,
    String botName, {
    required bool strict,
  }) async {
    _checkId(collectionId);
    _checkId(botName);
    final json = await _request(
      'PUT',
      ['v1', 'collections', collectionId, 'bots', botName],
      body: {'strict': strict},
    );
    final raw = json['assignment'];
    if (raw is! Map<String, dynamic>) {
      throw ApiException(ApiErrorKind.invalidResponse);
    }
    try {
      final assignment = BotCollectionAssignment.fromJson(raw);
      if (assignment == null) {
        throw ApiException(ApiErrorKind.invalidResponse);
      }
      return assignment;
    } on ApiException {
      rethrow;
    } catch (_) {
      throw ApiException(ApiErrorKind.invalidResponse);
    }
  }

  /// `POST /v1/collections/{id}/bots/{bot_name}/remove`: remove a bot
  /// assignment. True when the server removed one.
  Future<bool> removeBotCollection(String collectionId, String botName) async {
    _checkId(collectionId);
    _checkId(botName);
    final json = await _request(
      'POST',
      ['v1', 'collections', collectionId, 'bots', botName, 'remove'],
      body: const {},
    );
    return json['removed'] as bool? ?? true;
  }

  /// `GET /v1/documents/{id}/chunks/{idx}`: one chunk with its preceding and
  /// following context, page number and the document's SHA-256 — the
  /// verification endpoint behind `[cite:<doc_id>:<chunk_idx>]` handles.
  /// Null when the chunk or the route does not exist (404).
  Future<ChunkContext?> documentChunk(String documentId, int chunkIdx) async {
    if (!validCitationDocId(documentId)) {
      throw ApiException(
        ApiErrorKind.validation,
        detail: 'Invalid document id.',
      );
    }
    if (chunkIdx < 0) {
      throw ApiException(
        ApiErrorKind.validation,
        detail: 'Invalid chunk index.',
      );
    }
    final json = await _requestOptional(
      'GET',
      ['v1', 'documents', documentId, 'chunks', '$chunkIdx'],
    );
    if (json == null) {
      return null;
    }
    final raw = json['chunk'];
    if (raw is! Map<String, dynamic>) {
      throw ApiException(ApiErrorKind.invalidResponse);
    }
    try {
      final chunk = ChunkContext.fromJson(raw);
      if (chunk == null) {
        throw ApiException(ApiErrorKind.invalidResponse);
      }
      return chunk;
    } on ApiException {
      rethrow;
    } catch (_) {
      throw ApiException(ApiErrorKind.invalidResponse);
    }
  }
}

CreatedBot _checkCreatedBot(Map<String, dynamic> json, String id) {
  try {
    final raw = json['bot'];
    if (raw is! Map<String, dynamic>) {
      throw ApiException(ApiErrorKind.invalidResponse);
    }
    final bot = CreatedBot.fromJson(raw);
    if (bot.id != id ||
        bot.enabled ||
        bot.live ||
        bot.role != 'specialist' ||
        bot.tools.length > 32 ||
        bot.skills.length > 16 ||
        bot.requireApproval.length > 32 ||
        !_safeFleetFile(bot.botFile, id, 'toml') ||
        !_safeFleetFile(bot.promptFile, id, 'txt') ||
        bot.tools.any((tool) => tool == 'delegate' || !_boundedName(tool)) ||
        bot.skills.any((skill) => !validSkillId(skill)) ||
        bot.requireApproval.any(
          (tool) => !_boundedName(tool) || !bot.tools.contains(tool),
        )) {
      throw ApiException(ApiErrorKind.invalidResponse);
    }
    return bot;
  } on ApiException {
    rethrow;
  } catch (_) {
    throw ApiException(ApiErrorKind.invalidResponse);
  }
}

CreatedConversation _checkCreatedConversation(
  Map<String, dynamic> json,
  ConversationKind kind,
  String slug,
  String? parentId,
) {
  try {
    final raw = json['conversation'];
    if (raw is! Map<String, dynamic>) {
      throw ApiException(ApiErrorKind.invalidResponse);
    }
    final node = CreatedConversation.fromJson(raw);
    final expectedId = conversationNodeId(kind, slug);
    if (expectedId == null ||
        node.id != expectedId ||
        node.kind != kind.apiValue ||
        node.acceptsTurns != kind.acceptsTurns ||
        node.parentId != parentId) {
      throw ApiException(ApiErrorKind.invalidResponse);
    }
    return node;
  } on ApiException {
    rethrow;
  } catch (_) {
    throw ApiException(ApiErrorKind.invalidResponse);
  }
}

bool _boundedName(String value) {
  if (value.isEmpty || value.length > 64) {
    return false;
  }
  return value.codeUnits.every((b) {
    return (b >= 0x30 && b <= 0x39) ||
        (b >= 0x41 && b <= 0x5a) ||
        (b >= 0x61 && b <= 0x7a) ||
        b == 0x5f ||
        b == 0x2d;
  });
}

bool _safeFleetFile(String path, String id, String ext) {
  if (path.length > 256 ||
      path.contains('\\') ||
      path.contains(':') ||
      path.contains('..') ||
      path.startsWith('/') ||
      path.contains('//')) {
    return false;
  }
  for (final b in path.codeUnits) {
    final ok =
        (b >= 0x30 && b <= 0x39) ||
        (b >= 0x41 && b <= 0x5a) ||
        (b >= 0x61 && b <= 0x7a) ||
        b == 0x2f ||
        b == 0x2e ||
        b == 0x5f ||
        b == 0x2d;
    if (!ok) {
      return false;
    }
  }
  final slash = path.lastIndexOf('/');
  if (slash <= 0) {
    return false;
  }
  final dir = path.substring(0, slash);
  final file = path.substring(slash + 1);
  return dir.isNotEmpty && file == '$id.$ext';
}

bool _isControlRune(int r) => r <= 0x1f || (r >= 0x7f && r <= 0x9f);

bool _boundedSkillLabel(String value) {
  if (value.isEmpty || value.runes.length > 128) {
    return false;
  }
  for (final r in value.runes) {
    if (_isControlRune(r) || r == 0x2f || r == 0x5c || r == 0x3a) {
      return false;
    }
  }
  return true;
}

bool _safeSkillFile(String path, String id) {
  final nested = '/$id/SKILL.md';
  final flat = '$id/SKILL.md';
  if (path.length > 256 ||
      path.startsWith('/') ||
      path.contains('\\') ||
      path.contains(':') ||
      path.contains('..') ||
      path.contains('//') ||
      !(path.endsWith(nested) || path == flat)) {
    return false;
  }
  for (final b in path.codeUnits) {
    final ok =
        (b >= 0x30 && b <= 0x39) ||
        (b >= 0x41 && b <= 0x5a) ||
        (b >= 0x61 && b <= 0x7a) ||
        b == 0x2f ||
        b == 0x2e ||
        b == 0x5f ||
        b == 0x2d;
    if (!ok) {
      return false;
    }
  }
  return true;
}

CreatedSkill _checkCreatedSkill(Map<String, dynamic> json, String id) {
  try {
    final raw = json['skill'];
    if (raw is! Map<String, dynamic>) {
      throw ApiException(ApiErrorKind.invalidResponse);
    }
    final skill = CreatedSkill.fromJson(raw);
    if (skill.id != id ||
        skill.live ||
        !_boundedSkillLabel(skill.name) ||
        skill.description.runes.length > maxSkillDescriptionChars ||
        skill.description.runes.any(_isControlRune) ||
        !_safeSkillFile(skill.file, id)) {
      throw ApiException(ApiErrorKind.invalidResponse);
    }
    return skill;
  } on ApiException {
    rethrow;
  } catch (_) {
    throw ApiException(ApiErrorKind.invalidResponse);
  }
}
