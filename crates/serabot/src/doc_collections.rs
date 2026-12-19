//! Document collections & verifiable inline citations (0.75.4, Pillar 2).
//!
//! A *collection* is a named, per-user group of indexed documents. Bots can be
//! assigned collections (optionally `strict`, meaning the bot may only search
//! inside them), and retrieval can be scoped to a single collection so answers
//! stay inside an approved corpus.
//!
//! Citations use the handle format `[cite:<doc_id>:<chunk_idx>]`, where
//! `chunk_idx` is the chunk's `ordinal` inside its document. A handle is
//! resolved through [`crate::store::Store::get_chunk_with_context`], which
//! returns the chunk text, its surrounding context, the page number and the
//! document's SHA-256 source hash so every quote is verifiable.
//!
//! All types here are plain data; persistence lives in
//! [`crate::store_doc_collections`] (`impl Store`), and every store method
//! takes the acting `user_id` first.

use serde::{Deserialize, Serialize};

use crate::error::{Result, SeraError};

/// Maximum length of a collection name.
pub const MAX_COLLECTION_NAME_CHARS: usize = 120;
/// Maximum length of a collection description.
pub const MAX_COLLECTION_DESCRIPTION_CHARS: usize = 2_000;
/// Maximum collections one user may own.
pub const MAX_COLLECTIONS_PER_USER: i64 = 200;
/// Maximum documents one collection may hold.
pub const MAX_DOCUMENTS_PER_COLLECTION: i64 = 5_000;
/// Maximum collections assigned to one bot.
pub const MAX_COLLECTIONS_PER_BOT: i64 = 50;

/// One named group of the acting user's indexed documents.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DocCollection {
    pub id: String,
    #[serde(skip)]
    pub user_id: String,
    pub name: String,
    pub description: String,
    pub created_at: String,
    pub updated_at: String,
    /// Number of documents currently in the collection.
    #[serde(default)]
    pub document_count: i64,
}

/// One document membership row inside a collection.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CollectionMember {
    pub collection_id: String,
    pub document_id: String,
    pub added_at: String,
    /// Title of the indexed document, joined for display.
    #[serde(default)]
    pub document_title: String,
}

/// One bot-to-collection assignment.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BotCollectionAssignment {
    #[serde(skip)]
    pub user_id: String,
    pub bot_name: String,
    pub collection_id: String,
    /// When true the bot may only search inside its assigned collections.
    pub strict: bool,
    pub added_at: String,
    /// Collection name, joined for display.
    #[serde(default)]
    pub collection_name: String,
}

/// A parsed `[cite:<doc_id>:<chunk_idx>]` handle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CitationHandle {
    pub document_id: String,
    pub chunk_idx: i64,
}

/// Render the citation handle for one chunk: `[cite:<doc_id>:<chunk_idx>]`.
pub fn citation_handle(document_id: &str, chunk_idx: i64) -> String {
    format!("[cite:{document_id}:{chunk_idx}]")
}

/// Parse a `[cite:<doc_id>:<chunk_idx>]` handle. Returns `None` when the text
/// is not exactly one well-formed handle.
pub fn parse_citation_handle(text: &str) -> Option<CitationHandle> {
    let trimmed = text.trim();
    let inner = trimmed
        .strip_prefix("[cite:")?
        .strip_suffix(']')?;
    let (document_id, chunk_idx) = inner.rsplit_once(':')?;
    if document_id.is_empty()
        || document_id.len() > 128
        || !document_id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | ':'))
    {
        return None;
    }
    let chunk_idx: i64 = chunk_idx.parse().ok()?;
    if chunk_idx < 0 {
        return None;
    }
    Some(CitationHandle {
        document_id: document_id.to_owned(),
        chunk_idx,
    })
}

/// Find every citation handle embedded in a larger text (e.g. a model reply).
pub fn find_citation_handles(text: &str) -> Vec<CitationHandle> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find("[cite:") {
        let after = &rest[start..];
        if let Some(end) = after.find(']') {
            if let Some(handle) = parse_citation_handle(&after[..=end]) {
                out.push(handle);
            }
            rest = &after[end + 1..];
        } else {
            break;
        }
    }
    out
}

/// Validate a collection name: 1..=120 chars, no control characters.
pub fn validate_collection_name(name: &str) -> Result<String> {
    let trimmed = name.trim();
    if trimmed.is_empty()
        || trimmed.chars().count() > MAX_COLLECTION_NAME_CHARS
        || trimmed.chars().any(char::is_control)
    {
        return Err(SeraError::Validation(format!(
            "a collection name is 1-{MAX_COLLECTION_NAME_CHARS} characters"
        )));
    }
    Ok(trimmed.to_owned())
}

/// Validate a collection description: at most 2000 chars, no control characters.
pub fn validate_collection_description(description: &str) -> Result<String> {
    let trimmed = description.trim();
    if trimmed.chars().count() > MAX_COLLECTION_DESCRIPTION_CHARS
        || trimmed.chars().any(char::is_control)
    {
        return Err(SeraError::Validation(format!(
            "a collection description is at most {MAX_COLLECTION_DESCRIPTION_CHARS} characters"
        )));
    }
    Ok(trimmed.to_owned())
}

/// Collection-scoped RAG search: run the retriever over the acting user's
/// corpus, then keep only chunks whose document belongs to `collection_id`.
///
/// The collection must belong to the acting user (enforced by
/// [`crate::store::Store::collection_document_ids`]); a foreign or unknown
/// collection id yields `NotFound`, never another user's documents.
pub async fn search_collections(
    store: &crate::store::Store,
    retriever: &dyn crate::retrieval::Retriever,
    user_id: &str,
    collection_id: &str,
    query: &str,
    k: usize,
) -> Result<Vec<crate::retrieval::RetrievedChunk>> {
    let document_ids = store.collection_document_ids(user_id, collection_id)?;
    if document_ids.is_empty() {
        return Ok(Vec::new());
    }
    // Oversample so filtering by collection membership still leaves up to `k`
    // results when the collection is a small slice of the corpus.
    let oversample = (k.max(1) * 4).clamp(1, 100);
    let chunks = retriever
        .retrieve(user_id, query, oversample)
        .await?;
    let allowed: std::collections::HashSet<&str> =
        document_ids.iter().map(String::as_str).collect();
    let mut scoped: Vec<crate::retrieval::RetrievedChunk> = chunks
        .into_iter()
        .filter(|chunk| allowed.contains(chunk.document_id.as_str()))
        .collect();
    scoped.truncate(k.max(1));
    Ok(scoped)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn citation_handle_round_trips() {
        let handle = citation_handle("doc-abc-123", 7);
        assert_eq!(handle, "[cite:doc-abc-123:7]");
        let parsed = parse_citation_handle(&handle).expect("parses");
        assert_eq!(parsed.document_id, "doc-abc-123");
        assert_eq!(parsed.chunk_idx, 7);
    }

    #[test]
    fn citation_handle_rejects_malformed_input() {
        assert!(parse_citation_handle("[cite:doc:1]extra").is_none());
        assert!(parse_citation_handle("cite:doc:1").is_none());
        assert!(parse_citation_handle("[cite::1]").is_none());
        assert!(parse_citation_handle("[cite:doc:]").is_none());
        assert!(parse_citation_handle("[cite:doc:-1]").is_none());
        assert!(parse_citation_handle("[cite:doc:abc]").is_none());
        assert!(parse_citation_handle("[cite:doc:1").is_none());
        assert!(parse_citation_handle("[other:doc:1]").is_none());
        assert!(parse_citation_handle("").is_none());
    }

    #[test]
    fn find_citation_handles_extracts_all_from_text() {
        let text = "See [cite:doc-a:0] and also [cite:doc-b:3] for details. \
                    Not a cite: [cite:bad] or [cite:doc-c:x].";
        let handles = find_citation_handles(text);
        assert_eq!(handles.len(), 2);
        assert_eq!(handles[0].document_id, "doc-a");
        assert_eq!(handles[0].chunk_idx, 0);
        assert_eq!(handles[1].document_id, "doc-b");
        assert_eq!(handles[1].chunk_idx, 3);
    }

    #[test]
    fn collection_name_validation() {
        assert!(validate_collection_name("  Quarterly Reports  ").is_ok());
        assert_eq!(
            validate_collection_name("  Quarterly Reports  ").unwrap(),
            "Quarterly Reports"
        );
        assert!(validate_collection_name("").is_err());
        assert!(validate_collection_name("   ").is_err());
        assert!(validate_collection_name(&"n".repeat(121)).is_err());
        assert!(validate_collection_name("bad\u{0000}name").is_err());
    }

    #[tokio::test]
    async fn search_collections_scopes_results_to_member_documents() {
        use std::sync::Arc;
        use crate::embeddings::{DeterministicTestEmbedder, Embedder};
        use crate::retrieval::SqliteRetriever;

        let store = crate::store::Store::open_in_memory(384).expect("store");
        let user = store.admin_user_id().expect("admin");
        let now = crate::store::now_string();
        let embedder = DeterministicTestEmbedder::new(384);

        // Two documents, each with one chunk; only doc-a goes in the collection.
        let texts = vec!["alpha evidence".to_owned(), "alpha other".to_owned()];
        let vectors = embedder.embed(texts.clone()).await.expect("vectors");
        {
            let connection = store.connection().expect("connection");
            for (doc_id, text, vector) in
                [("doc-a", &texts[0], &vectors[0]), ("doc-b", &texts[1], &vectors[1])]
            {
                connection
                    .execute(
                        "INSERT INTO documents(id, source_path, sha256, title, mime, pages, status, error, created_at, updated_at, user_id)
                         VALUES (?1, ?2, ?3, ?4, 'text/plain', 1, 'ready', NULL, ?5, ?5, ?6)",
                        rusqlite::params![doc_id, format!("/tmp/{doc_id}.txt"), format!("sha-{doc_id}"), format!("Title {doc_id}"), now, user],
                    )
                    .expect("document");
                connection
                    .execute(
                        "INSERT INTO chunks(id, document_id, page, ordinal, text, created_at)
                         VALUES (?1, ?2, 1, 0, ?3, ?4)",
                        rusqlite::params![format!("{doc_id}-chunk"), doc_id, text, now],
                    )
                    .expect("chunk");
                let mut bytes = Vec::new();
                for value in vector {
                    bytes.extend_from_slice(&value.to_le_bytes());
                }
                connection
                    .execute(
                        "INSERT INTO chunk_vectors(chunk_id, embedding) VALUES (?1, ?2)",
                        rusqlite::params![format!("{doc_id}-chunk"), bytes],
                    )
                    .expect("vector");
            }
        }

        let collection = store
            .create_collection(&user, "Scoped", "")
            .expect("collection");
        store
            .add_document_to_collection(&user, &collection.id, "doc-a")
            .expect("add doc-a");

        let retriever = SqliteRetriever::new(store.clone(), Arc::new(embedder), 8);
        let results = search_collections(
            &store,
            &retriever,
            &user,
            &collection.id,
            "alpha",
            8,
        )
        .await
        .expect("search");

        // Only doc-a is in the collection, so doc-b never surfaces.
        assert!(!results.is_empty());
        assert!(results.iter().all(|c| c.document_id == "doc-a"));

        // An empty collection returns nothing.
        let empty = store.create_collection(&user, "Empty", "").expect("empty");
        let none = search_collections(&store, &retriever, &user, &empty.id, "alpha", 8)
            .await
            .expect("empty search");
        assert!(none.is_empty());

        // A foreign collection id is NotFound, not an empty result.
        let other = store
            .create_user("microsoft:other", "other@example.example", "Other")
            .unwrap();
        assert!(
            search_collections(&store, &retriever, &other.id, &collection.id, "alpha", 8)
                .await
                .is_err()
        );
    }
}
