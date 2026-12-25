// Data models for MCP Tool-Schema Integrity (server `0.75.6`, Pillar 4):
// a per-tool schema hash pinned for each marketplace MCP server, the last
// hash seen, and the status that falls out of comparing them.

import 'dart:convert';

/// One pinned tool schema (`GET /v1/marketplace/integrity`).
class IntegrityPin {
  const IntegrityPin({
    required this.id,
    this.serverUrl = '',
    this.toolName = '',
    this.schemaSha256 = '',
    this.schemaJson = '',
    this.lastSchemaSha256 = '',
    this.lastSchemaJson = '',
    this.status = 'pinned',
    this.pinnedAt = '',
    this.lastSeenAt = '',
  });

  factory IntegrityPin.fromJson(Map<String, dynamic> json) {
    return IntegrityPin(
      id: json['id']?.toString() ?? '',
      serverUrl: json['server_url']?.toString() ?? '',
      toolName: json['tool_name']?.toString() ?? '',
      schemaSha256: json['schema_sha256']?.toString() ?? '',
      schemaJson: _schemaText(json['schema_json']),
      lastSchemaSha256: json['last_schema_sha256']?.toString() ?? '',
      lastSchemaJson: _schemaText(json['last_schema_json']),
      status: json['status']?.toString() ?? 'pinned',
      pinnedAt: json['pinned_at']?.toString() ?? '',
      lastSeenAt: json['last_seen_at']?.toString() ?? '',
    );
  }

  final String id;
  final String serverUrl;
  final String toolName;

  /// The pinned schema hash (SHA-256 hex).
  final String schemaSha256;

  /// The pinned schema body, as canonical JSON text.
  final String schemaJson;

  /// The last schema hash observed on the server.
  final String lastSchemaSha256;

  /// The last schema body observed on the server, as canonical JSON text.
  final String lastSchemaJson;

  /// `pinned` | `changed` | `blocked` | `removed`. Unknown values are kept
  /// as-is and render as a neutral badge, so a newer server never breaks
  /// this client.
  final String status;

  /// ISO8601 timestamps, empty when the server omits them.
  final String pinnedAt;
  final String lastSeenAt;

  bool get isChanged => status == 'changed';
  bool get isBlocked => status == 'blocked';
  bool get isRemoved => status == 'removed';

  /// True when both hashes are known and differ.
  bool get schemasDiffer =>
      schemaSha256.isNotEmpty &&
      lastSchemaSha256.isNotEmpty &&
      schemaSha256 != lastSchemaSha256;

  /// Accepts a schema body as a JSON string or an already-decoded object.
  static String _schemaText(Object? raw) {
    if (raw == null) return '';
    if (raw is String) return raw;
    if (raw is Map || raw is List) {
      try {
        return jsonEncode(raw);
      } catch (_) {
        return '';
      }
    }
    return '';
  }
}

/// Parses the `pins` / `changes` list of a marketplace integrity response.
/// Throws [FormatException] on a malformed shape; the API client maps that
/// to an invalid-response error.
List<IntegrityPin> parseIntegrityPins(Map<String, dynamic> json, String key) {
  final raw = json[key];
  if (raw is! List || raw.length > 200) {
    throw const FormatException('integrity list missing or too long');
  }
  final pins = <IntegrityPin>[];
  for (final row in raw) {
    if (row is! Map<String, dynamic>) {
      throw const FormatException('integrity row is not an object');
    }
    pins.add(IntegrityPin.fromJson(row));
  }
  return pins;
}
