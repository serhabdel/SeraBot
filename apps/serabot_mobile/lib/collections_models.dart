// Document collections & verifiable inline citations (0.75.4, Pillar 2):
// parsing for `GET /v1/collections*`, `GET /v1/documents*` and the
// `[cite:<doc_id>:<chunk_idx>]` handle, plus the best-effort match between
// global-Library items and collection members.
// Mirrors crates/serabot/src/doc_collections.rs and the ChunkContext of
// crates/serabot/src/store_doc_collections.rs. Every field is optional on the
// wire: a missing or wrong-typed value falls back to its default and bad rows
// are skipped, so the screens never break on an older or newer server.

import 'bot_library_models.dart';
import 'usage_insights_models.dart';
import 'validation.dart';

/// Server caps mirrored from doc_collections.rs; parsing stays bounded by them.
const maxCollections = 200;
const maxCollectionMembers = 5000;
const maxBotCollectionAssignments = 50;
const maxIndexedDocuments = 5000;

/// One named collection of indexed documents (`GET /v1/collections` row).
class DocCollection {
  const DocCollection({
    required this.id,
    required this.name,
    this.description = '',
    this.createdAt = '',
    this.updatedAt = '',
    this.documentCount = 0,
  });

  /// Null when the row is unusable (no valid id or no name).
  static DocCollection? fromJson(Map<String, dynamic> json) {
    final id = insightText(json['id'], 128);
    final name = insightText(json['name'], 120);
    if (!validId(id) || name.isEmpty) {
      return null;
    }
    return DocCollection(
      id: id,
      name: name,
      description: insightText(json['description'], 2000),
      createdAt: insightText(json['created_at'], 64),
      updatedAt: insightText(json['updated_at'], 64),
      documentCount: insightInt(json['document_count']),
    );
  }

  final String id;
  final String name;
  final String description;
  final String createdAt;
  final String updatedAt;
  final int documentCount;
}

/// One document membership row inside a collection
/// (`GET /v1/collections/{id}/documents` row).
class CollectionMember {
  const CollectionMember({
    required this.collectionId,
    required this.documentId,
    this.addedAt = '',
    this.documentTitle = '',
  });

  /// Null when the row carries no usable document id.
  static CollectionMember? fromJson(Map<String, dynamic> json) {
    final documentId = insightText(json['document_id'], 128);
    if (documentId.isEmpty) {
      return null;
    }
    return CollectionMember(
      collectionId: insightText(json['collection_id'], 128),
      documentId: documentId,
      addedAt: insightText(json['added_at'], 64),
      documentTitle: insightText(json['document_title'], 500),
    );
  }

  final String collectionId;
  final String documentId;
  final String addedAt;

  /// Title of the indexed document, joined by the server for display.
  final String documentTitle;
}

/// One bot-to-collection assignment
/// (`GET /v1/collections/{id}/bots/{bot_name}` row).
class BotCollectionAssignment {
  const BotCollectionAssignment({
    required this.botName,
    required this.collectionId,
    this.strict = false,
    this.addedAt = '',
    this.collectionName = '',
  });

  /// Null when the row carries no usable collection id.
  static BotCollectionAssignment? fromJson(Map<String, dynamic> json) {
    final collectionId = insightText(json['collection_id'], 128);
    if (collectionId.isEmpty) {
      return null;
    }
    return BotCollectionAssignment(
      botName: insightText(json['bot_name'], 128),
      collectionId: collectionId,
      strict: json['strict'] as bool? ?? false,
      addedAt: insightText(json['added_at'], 64),
      collectionName: insightText(json['collection_name'], 120),
    );
  }

  final String botName;
  final String collectionId;

  /// When true the bot may only search inside its assigned collections.
  final bool strict;

  final String addedAt;

  /// Collection name, joined by the server for display.
  final String collectionName;
}

/// One indexed RAG document (`GET /v1/documents` row). Only the fields the
/// collection match and the citation sheet need are kept.
class IndexedDocument {
  const IndexedDocument({
    required this.id,
    this.title = '',
    this.sha256 = '',
    this.mime = '',
    this.pages,
    this.status = '',
    this.chunkCount = 0,
  });

  /// Null when the row carries no usable id.
  static IndexedDocument? fromJson(Map<String, dynamic> json) {
    final id = insightText(json['id'], 128);
    if (id.isEmpty) {
      return null;
    }
    final pages = json['pages'];
    return IndexedDocument(
      id: id,
      title: insightText(json['title'], 500),
      sha256: insightText(json['sha256'], 64),
      mime: insightText(json['mime'], 128),
      pages: pages is num && pages.isFinite && pages >= 0
          ? pages.toInt()
          : null,
      status: insightText(json['status'], 32),
      chunkCount: insightInt(json['chunk_count']),
    );
  }

  final String id;
  final String title;

  /// Hex SHA-256 of the source file; matches the artifact hash of the same
  /// bytes in the global Library.
  final String sha256;

  final String mime;
  final int? pages;
  final String status;
  final int chunkCount;
}

/// One chunk resolved for a citation, with its surrounding context and the
/// document's source hash so the quote can be verified against the original
/// (`GET /v1/documents/{id}/chunks/{idx}` -> `chunk`).
class ChunkContext {
  const ChunkContext({
    required this.documentId,
    this.documentTitle = '',
    this.documentSha256 = '',
    this.chunkId = '',
    this.chunkIdx = 0,
    this.page = 0,
    this.text = '',
    this.precedingText = '',
    this.followingText = '',
    this.totalChunks = 0,
  });

  /// Null when the row carries no usable document id.
  static ChunkContext? fromJson(Map<String, dynamic> json) {
    final documentId = insightText(json['document_id'], 128);
    if (documentId.isEmpty) {
      return null;
    }
    return ChunkContext(
      documentId: documentId,
      documentTitle: insightText(json['document_title'], 500),
      documentSha256: insightText(json['document_sha256'], 64),
      chunkId: insightText(json['chunk_id'], 128),
      chunkIdx: insightInt(json['chunk_idx']),
      // Pages are 1-based on the server; chunk ordinals are 0-based.
      page: insightInt(json['page']),
      text: insightText(json['text'], 100000),
      precedingText: insightText(json['preceding_text'], 100000),
      followingText: insightText(json['following_text'], 100000),
      totalChunks: insightInt(json['total_chunks']),
    );
  }

  final String documentId;
  final String documentTitle;
  final String documentSha256;
  final String chunkId;

  /// 0-based ordinal of the chunk inside the document.
  final int chunkIdx;

  /// 1-based page number, 0 when the server did not record one.
  final int page;

  /// The cited chunk's own text.
  final String text;

  /// Text of the chunks immediately before and after, for reading context.
  final String precedingText;
  final String followingText;

  /// Total chunks in this document.
  final int totalChunks;
}

/// A parsed `[cite:<doc_id>:<chunk_idx>]` handle.
class CitationHandle {
  const CitationHandle({required this.documentId, required this.chunkIdx});

  final String documentId;

  /// 0-based chunk ordinal, mirroring the server.
  final int chunkIdx;

  @override
  bool operator ==(Object other) =>
      other is CitationHandle &&
      other.documentId == documentId &&
      other.chunkIdx == chunkIdx;

  @override
  int get hashCode => Object.hash(documentId, chunkIdx);
}

/// True for a document id as the server accepts it in
/// `[cite:...]` handles and `GET /v1/documents/{id}/...`: 1-128 ASCII
/// alphanumerics, `-`, `_`, `.` or `:` (crates/serabot/src/util.rs
/// `validate_id`). Unlike [validId] this also allows `.`, which indexed
/// document ids may carry.
bool validCitationDocId(String id) {
  if (id.isEmpty || id.length > 128) {
    return false;
  }
  return id.runes.every((r) {
    if (r > 0x7f) {
      return false;
    }
    return (r >= 0x30 && r <= 0x39) ||
        (r >= 0x41 && r <= 0x5a) ||
        (r >= 0x61 && r <= 0x7a) ||
        r == 0x2d ||
        r == 0x5f ||
        r == 0x2e ||
        r == 0x3a;
  });
}

/// Parse a `[cite:<doc_id>:<chunk_idx>]` handle. Returns null when the text
/// is not exactly one well-formed handle. Mirrors
/// `parse_citation_handle` in doc_collections.rs: the document id is
/// everything before the last colon, the chunk index a non-negative integer.
CitationHandle? parseCitationHandle(String text) {
  final trimmed = text.trim();
  if (!trimmed.startsWith('[cite:') || !trimmed.endsWith(']')) {
    return null;
  }
  final inner = trimmed.substring(6, trimmed.length - 1);
  final colon = inner.lastIndexOf(':');
  if (colon <= 0 || colon == inner.length - 1) {
    return null;
  }
  final documentId = inner.substring(0, colon);
  if (!validCitationDocId(documentId)) {
    return null;
  }
  final chunkIdx = int.tryParse(inner.substring(colon + 1));
  if (chunkIdx == null || chunkIdx < 0) {
    return null;
  }
  return CitationHandle(documentId: documentId, chunkIdx: chunkIdx);
}

/// The `collections` list of a `GET /v1/collections` body. Bad rows are
/// skipped and the list is bounded.
List<DocCollection> parseCollections(Map<String, dynamic> json) {
  final rows = json['collections'];
  if (rows is! List) {
    return const [];
  }
  final out = <DocCollection>[];
  for (final row in rows.whereType<Map<String, dynamic>>()) {
    if (out.length >= maxCollections) {
      break;
    }
    final collection = DocCollection.fromJson(row);
    if (collection != null) {
      out.add(collection);
    }
  }
  return out;
}

/// The `documents` list of a `GET /v1/collections/{id}/documents` body.
List<CollectionMember> parseCollectionMembers(Map<String, dynamic> json) {
  final rows = json['documents'];
  if (rows is! List) {
    return const [];
  }
  final out = <CollectionMember>[];
  for (final row in rows.whereType<Map<String, dynamic>>()) {
    if (out.length >= maxCollectionMembers) {
      break;
    }
    final member = CollectionMember.fromJson(row);
    if (member != null) {
      out.add(member);
    }
  }
  return out;
}

/// The `assignments` list of a `GET /v1/collections/{id}/bots/{bot}` body.
List<BotCollectionAssignment> parseBotCollectionAssignments(
  Map<String, dynamic> json,
) {
  final rows = json['assignments'];
  if (rows is! List) {
    return const [];
  }
  final out = <BotCollectionAssignment>[];
  for (final row in rows.whereType<Map<String, dynamic>>()) {
    if (out.length >= maxBotCollectionAssignments) {
      break;
    }
    final assignment = BotCollectionAssignment.fromJson(row);
    if (assignment != null) {
      out.add(assignment);
    }
  }
  return out;
}

/// The `documents` list of a `GET /v1/documents` body.
List<IndexedDocument> parseIndexedDocuments(Map<String, dynamic> json) {
  final rows = json['documents'];
  if (rows is! List) {
    return const [];
  }
  final out = <IndexedDocument>[];
  for (final row in rows.whereType<Map<String, dynamic>>()) {
    if (out.length >= maxIndexedDocuments) {
      break;
    }
    final document = IndexedDocument.fromJson(row);
    if (document != null) {
      out.add(document);
    }
  }
  return out;
}

/// Best-effort match between global-Library items and collections, as a map
/// of library item id -> ids of the collections the item belongs to.
///
/// A collection's members are indexed documents, while the Library lists
/// files (artifact hashes for generated items, attachment ids for uploads),
/// so the match is heuristic and exact where it can be: an item belongs to a
/// collection when its artifact hash equals a member document's SHA-256, when
/// its id equals a member document id, or when its label/filename equals a
/// member document's title (indexed titles derive from the file name). Items
/// that match nothing simply show no collection tag.
Map<String, Set<String>> matchLibraryItemsToCollections({
  required List<BotLibraryItem> items,
  required List<DocCollection> collections,
  required Map<String, List<CollectionMember>> membersByCollection,
  required Map<String, IndexedDocument> documentsById,
}) {
  final out = <String, Set<String>>{};
  if (items.isEmpty || collections.isEmpty) {
    return out;
  }
  for (final collection in collections) {
    final members = membersByCollection[collection.id] ?? const [];
    if (members.isEmpty) {
      continue;
    }
    final keys = <String>{};
    for (final member in members) {
      keys.add(member.documentId.toLowerCase());
      final title = member.documentTitle.trim().toLowerCase();
      if (title.isNotEmpty) {
        keys.add(title);
      }
      final document = documentsById[member.documentId];
      if (document != null) {
        final sha = document.sha256.trim().toLowerCase();
        if (sha.isNotEmpty) {
          keys.add(sha);
        }
        final docTitle = document.title.trim().toLowerCase();
        if (docTitle.isNotEmpty) {
          keys.add(docTitle);
        }
      }
    }
    for (final item in items) {
      final candidates = <String>{
        item.id.toLowerCase(),
        item.label.trim().toLowerCase(),
        (item.filename ?? '').trim().toLowerCase(),
      }..remove('');
      if (candidates.any(keys.contains)) {
        out.putIfAbsent(item.id, () => <String>{}).add(collection.id);
      }
    }
  }
  return out;
}
