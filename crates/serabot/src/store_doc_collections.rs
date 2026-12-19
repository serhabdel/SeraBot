//! Document collections persistence (0.75.4, Pillar 2): per-user collections
//! of indexed documents, bot-to-collection assignments, and verifiable chunk
//! context retrieval for inline citations.
//!
//! Like the rest of the store, every method takes the acting `user_id` first
//! and filters every query on it — there is no unscoped path to a collection,
//! a membership row, a bot assignment, or a chunk of another user's document.

use rusqlite::{OptionalExtension, params};

use crate::doc_collections::{
    BotCollectionAssignment, CollectionMember, DocCollection, MAX_COLLECTIONS_PER_BOT,
    MAX_COLLECTIONS_PER_USER, MAX_DOCUMENTS_PER_COLLECTION, validate_collection_description,
    validate_collection_name,
};
use crate::domain::new_id;
use crate::error::{Result, SeraError};
use crate::store::{Store, now_string};

/// One chunk resolved for a citation, with its surrounding context and the
/// document's source hash so the quote can be verified against the original.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct ChunkContext {
    pub document_id: String,
    pub document_title: String,
    pub document_sha256: String,
    pub chunk_id: String,
    pub chunk_idx: i64,
    pub page: i64,
    /// The cited chunk's own text.
    pub text: String,
    /// Text of the chunks immediately before and after, for reading context.
    pub preceding_text: String,
    pub following_text: String,
    /// Total chunks in this document.
    pub total_chunks: i64,
}

impl Store {
    // ---------------------------------------------------------- collections --

    /// Create a named collection for the acting user.
    pub fn create_collection(
        &self,
        user_id: &str,
        name: &str,
        description: &str,
    ) -> Result<DocCollection> {
        let name = validate_collection_name(name)?;
        let description = validate_collection_description(description)?;
        let connection = self.connection()?;
        let existing: i64 = connection.query_row(
            "SELECT COUNT(*) FROM doc_collections WHERE user_id = ?1",
            params![user_id],
            |r| r.get(0),
        )?;
        if existing >= MAX_COLLECTIONS_PER_USER {
            return Err(SeraError::Validation(format!(
                "at most {MAX_COLLECTIONS_PER_USER} collections are allowed"
            )));
        }
        let id = new_id();
        let now = now_string();
        connection
            .execute(
                "INSERT INTO doc_collections (id, user_id, name, description, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?5)",
                params![id, user_id, name, description, now],
            )
            .map_err(|e| {
                if let rusqlite::Error::SqliteFailure(inner, _) = &e
                    && inner.code == rusqlite::ErrorCode::ConstraintViolation
                {
                    return SeraError::Validation(format!(
                        "a collection named '{name}' already exists"
                    ));
                }
                SeraError::from(e)
            })?;
        Ok(DocCollection {
            id,
            user_id: user_id.to_owned(),
            name,
            description,
            created_at: now.clone(),
            updated_at: now,
            document_count: 0,
        })
    }

    /// List the acting user's collections, most recently updated first.
    pub fn list_collections(&self, user_id: &str) -> Result<Vec<DocCollection>> {
        let connection = self.connection()?;
        let mut stmt = connection.prepare(
            "SELECT c.id, c.user_id, c.name, c.description, c.created_at, c.updated_at,
                    (SELECT COUNT(*) FROM doc_collection_members m
                     WHERE m.collection_id = c.id) AS document_count
             FROM doc_collections c
             WHERE c.user_id = ?1
             ORDER BY c.updated_at DESC, c.id ASC",
        )?;
        let rows = stmt.query_map(params![user_id], |row| {
            Ok(DocCollection {
                id: row.get(0)?,
                user_id: row.get(1)?,
                name: row.get(2)?,
                description: row.get(3)?,
                created_at: row.get(4)?,
                updated_at: row.get(5)?,
                document_count: row.get(6)?,
            })
        })?;
        Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
    }

    /// Get one collection owned by the acting user.
    pub fn get_collection(
        &self,
        user_id: &str,
        collection_id: &str,
    ) -> Result<Option<DocCollection>> {
        let connection = self.connection()?;
        let mut stmt = connection.prepare(
            "SELECT c.id, c.user_id, c.name, c.description, c.created_at, c.updated_at,
                    (SELECT COUNT(*) FROM doc_collection_members m
                     WHERE m.collection_id = c.id) AS document_count
             FROM doc_collections c
             WHERE c.id = ?1 AND c.user_id = ?2",
        )?;
        stmt.query_row(params![collection_id, user_id], |row| {
            Ok(DocCollection {
                id: row.get(0)?,
                user_id: row.get(1)?,
                name: row.get(2)?,
                description: row.get(3)?,
                created_at: row.get(4)?,
                updated_at: row.get(5)?,
                document_count: row.get(6)?,
            })
        })
        .optional()
        .map_err(SeraError::from)
    }

    /// Update a collection's name and/or description. Both fields are required
    /// (pass the existing values to keep them unchanged).
    pub fn update_collection(
        &self,
        user_id: &str,
        collection_id: &str,
        name: &str,
        description: &str,
    ) -> Result<DocCollection> {
        let name = validate_collection_name(name)?;
        let description = validate_collection_description(description)?;
        let connection = self.connection()?;
        let now = now_string();
        let changed = connection.execute(
            "UPDATE doc_collections SET name = ?3, description = ?4, updated_at = ?5
             WHERE id = ?1 AND user_id = ?2",
            params![collection_id, user_id, name, description, now],
        )?;
        if changed == 0 {
            return Err(SeraError::NotFound(format!("collection {collection_id}")));
        }
        drop(connection);
        self.get_collection(user_id, collection_id)?
            .ok_or_else(|| SeraError::NotFound(format!("collection {collection_id}")))
    }

    /// Delete a collection. Membership rows and bot assignments cascade.
    pub fn delete_collection(&self, user_id: &str, collection_id: &str) -> Result<bool> {
        let connection = self.connection()?;
        let changed = connection.execute(
            "DELETE FROM doc_collections WHERE id = ?1 AND user_id = ?2",
            params![collection_id, user_id],
        )?;
        Ok(changed > 0)
    }

    // ------------------------------------------------------------ membership --

    /// Add one of the acting user's indexed documents to a collection.
    /// Returns `false` when the document was already a member.
    pub fn add_document_to_collection(
        &self,
        user_id: &str,
        collection_id: &str,
        document_id: &str,
    ) -> Result<bool> {
        let mut connection = self.connection()?;
        let tx = connection.transaction()?;
        // The collection must belong to the acting user.
        let collection_owned: bool = tx
            .query_row(
                "SELECT 1 FROM doc_collections WHERE id = ?1 AND user_id = ?2",
                params![collection_id, user_id],
                |_| Ok(true),
            )
            .optional()?
            .is_some();
        if !collection_owned {
            return Err(SeraError::NotFound(format!("collection {collection_id}")));
        }
        // The document must be one of the acting user's indexed documents.
        let document_owned: bool = tx
            .query_row(
                "SELECT 1 FROM documents WHERE id = ?1 AND user_id = ?2",
                params![document_id, user_id],
                |_| Ok(true),
            )
            .optional()?
            .is_some();
        if !document_owned {
            return Err(SeraError::NotFound(format!("document {document_id}")));
        }
        let count: i64 = tx.query_row(
            "SELECT COUNT(*) FROM doc_collection_members WHERE collection_id = ?1",
            params![collection_id],
            |r| r.get(0),
        )?;
        let already: bool = tx
            .query_row(
                "SELECT 1 FROM doc_collection_members
                 WHERE collection_id = ?1 AND document_id = ?2",
                params![collection_id, document_id],
                |_| Ok(true),
            )
            .optional()?
            .is_some();
        if already {
            tx.commit()?;
            return Ok(false);
        }
        if count >= MAX_DOCUMENTS_PER_COLLECTION {
            return Err(SeraError::Validation(format!(
                "at most {MAX_DOCUMENTS_PER_COLLECTION} documents per collection"
            )));
        }
        tx.execute(
            "INSERT INTO doc_collection_members (collection_id, document_id, added_at)
             VALUES (?1, ?2, ?3)",
            params![collection_id, document_id, now_string()],
        )?;
        tx.execute(
            "UPDATE doc_collections SET updated_at = ?2 WHERE id = ?1",
            params![collection_id, now_string()],
        )?;
        tx.commit()?;
        Ok(true)
    }

    /// Remove a document from a collection. Returns `false` when it was not a member.
    pub fn remove_document_from_collection(
        &self,
        user_id: &str,
        collection_id: &str,
        document_id: &str,
    ) -> Result<bool> {
        let connection = self.connection()?;
        // Scope through the collection's owner so another user's collection
        // can never be mutated even with a guessed id.
        let changed = connection.execute(
            "DELETE FROM doc_collection_members
             WHERE collection_id = ?1 AND document_id = ?2
               AND collection_id IN (SELECT id FROM doc_collections WHERE id = ?1 AND user_id = ?3)",
            params![collection_id, document_id, user_id],
        )?;
        Ok(changed > 0)
    }

    /// List the documents in one of the acting user's collections.
    pub fn list_collection_documents(
        &self,
        user_id: &str,
        collection_id: &str,
    ) -> Result<Vec<CollectionMember>> {
        // Verify ownership first so a foreign collection id yields NotFound
        // rather than an empty list.
        if self.get_collection(user_id, collection_id)?.is_none() {
            return Err(SeraError::NotFound(format!("collection {collection_id}")));
        }
        let connection = self.connection()?;
        let mut stmt = connection.prepare(
            "SELECT m.collection_id, m.document_id, m.added_at, d.title
             FROM doc_collection_members m
             JOIN documents d ON d.id = m.document_id AND d.user_id = ?2
             WHERE m.collection_id = ?1
             ORDER BY m.added_at ASC, m.document_id ASC",
        )?;
        let rows = stmt.query_map(params![collection_id, user_id], |row| {
            Ok(CollectionMember {
                collection_id: row.get(0)?,
                document_id: row.get(1)?,
                added_at: row.get(2)?,
                document_title: row.get(3)?,
            })
        })?;
        Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
    }

    /// The document ids inside one of the acting user's collections. Used to
    /// scope retrieval to a collection.
    pub fn collection_document_ids(
        &self,
        user_id: &str,
        collection_id: &str,
    ) -> Result<Vec<String>> {
        if self.get_collection(user_id, collection_id)?.is_none() {
            return Err(SeraError::NotFound(format!("collection {collection_id}")));
        }
        let connection = self.connection()?;
        let mut stmt = connection.prepare(
            "SELECT m.document_id FROM doc_collection_members m
             JOIN documents d ON d.id = m.document_id AND d.user_id = ?2
             WHERE m.collection_id = ?1
             ORDER BY m.added_at ASC, m.document_id ASC",
        )?;
        let rows = stmt.query_map(params![collection_id, user_id], |row| {
            row.get::<_, String>(0)
        })?;
        Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
    }

    // ------------------------------------------------------ bot assignment --

    /// Assign a collection to one of the acting user's bots. `strict = true`
    /// restricts the bot's retrieval to its assigned collections.
    pub fn assign_collection_to_bot(
        &self,
        user_id: &str,
        bot_name: &str,
        collection_id: &str,
        strict: bool,
    ) -> Result<BotCollectionAssignment> {
        let bot_name = bot_name.trim();
        if bot_name.is_empty() || bot_name.chars().count() > 128 {
            return Err(SeraError::Validation("invalid bot name".into()));
        }
        if self.get_collection(user_id, collection_id)?.is_none() {
            return Err(SeraError::NotFound(format!("collection {collection_id}")));
        }
        let connection = self.connection()?;
        let existing: i64 = connection.query_row(
            "SELECT COUNT(*) FROM bot_collections WHERE user_id = ?1 AND bot_name = ?2",
            params![user_id, bot_name],
            |r| r.get(0),
        )?;
        let already: bool = connection
            .query_row(
                "SELECT 1 FROM bot_collections
                 WHERE user_id = ?1 AND bot_name = ?2 AND collection_id = ?3",
                params![user_id, bot_name, collection_id],
                |_| Ok(true),
            )
            .optional()?
            .is_some();
        if !already && existing >= MAX_COLLECTIONS_PER_BOT {
            return Err(SeraError::Validation(format!(
                "at most {MAX_COLLECTIONS_PER_BOT} collections per bot"
            )));
        }
        let now = now_string();
        connection.execute(
            "INSERT INTO bot_collections (user_id, bot_name, collection_id, strict, added_at)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(user_id, bot_name, collection_id)
             DO UPDATE SET strict = excluded.strict",
            params![user_id, bot_name, collection_id, i64::from(strict), now],
        )?;
        Ok(BotCollectionAssignment {
            user_id: user_id.to_owned(),
            bot_name: bot_name.to_owned(),
            collection_id: collection_id.to_owned(),
            strict,
            added_at: now,
            collection_name: String::new(),
        })
    }

    /// List the collections assigned to one of the acting user's bots.
    pub fn list_bot_collections(
        &self,
        user_id: &str,
        bot_name: &str,
    ) -> Result<Vec<BotCollectionAssignment>> {
        let connection = self.connection()?;
        let mut stmt = connection.prepare(
            "SELECT b.user_id, b.bot_name, b.collection_id, b.strict, b.added_at, c.name
             FROM bot_collections b
             JOIN doc_collections c ON c.id = b.collection_id AND c.user_id = b.user_id
             WHERE b.user_id = ?1 AND b.bot_name = ?2
             ORDER BY b.added_at ASC, b.collection_id ASC",
        )?;
        let rows = stmt.query_map(params![user_id, bot_name], |row| {
            Ok(BotCollectionAssignment {
                user_id: row.get(0)?,
                bot_name: row.get(1)?,
                collection_id: row.get(2)?,
                strict: row.get::<_, i64>(3)? != 0,
                added_at: row.get(4)?,
                collection_name: row.get(5)?,
            })
        })?;
        Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
    }

    /// Remove a collection assignment from a bot. Returns `false` when it was
    /// not assigned.
    pub fn remove_bot_collection(
        &self,
        user_id: &str,
        bot_name: &str,
        collection_id: &str,
    ) -> Result<bool> {
        let connection = self.connection()?;
        let changed = connection.execute(
            "DELETE FROM bot_collections
             WHERE user_id = ?1 AND bot_name = ?2 AND collection_id = ?3",
            params![user_id, bot_name, collection_id],
        )?;
        Ok(changed > 0)
    }

    /// True when the bot has at least one `strict` collection assignment —
    /// meaning its retrieval must stay inside those collections.
    pub fn bot_has_strict_collections(&self, user_id: &str, bot_name: &str) -> Result<bool> {
        let connection = self.connection()?;
        let found: bool = connection
            .query_row(
                "SELECT 1 FROM bot_collections
                 WHERE user_id = ?1 AND bot_name = ?2 AND strict = 1
                 LIMIT 1",
                params![user_id, bot_name],
                |_| Ok(true),
            )
            .optional()?
            .is_some();
        Ok(found)
    }

    // -------------------------------------------------------- chunk context --

    /// Count the chunks of one of the acting user's documents. UID-scoped:
    /// returns `NotFound` for another user's document.
    pub fn count_document_chunks(&self, user_id: &str, document_id: &str) -> Result<i64> {
        let connection = self.connection()?;
        let owned: bool = connection
            .query_row(
                "SELECT 1 FROM documents WHERE id = ?1 AND user_id = ?2",
                params![document_id, user_id],
                |_| Ok(true),
            )
            .optional()?
            .is_some();
        if !owned {
            return Err(SeraError::NotFound(format!("document {document_id}")));
        }
        let count: i64 = connection.query_row(
            "SELECT COUNT(*) FROM chunks WHERE document_id = ?1",
            params![document_id],
            |r| r.get(0),
        )?;
        Ok(count)
    }

    /// Resolve one chunk of one of the acting user's documents for a citation:
    /// the chunk text, its immediate neighbours for reading context, the page
    /// number, and the document's SHA-256 source hash.
    ///
    /// `chunk_idx` is the chunk's `ordinal` within the document (the same index
    /// used in `[cite:<doc_id>:<chunk_idx>]` handles).
    pub fn get_chunk_with_context(
        &self,
        user_id: &str,
        document_id: &str,
        chunk_idx: i64,
    ) -> Result<ChunkContext> {
        if chunk_idx < 0 {
            return Err(SeraError::Validation("invalid chunk index".into()));
        }
        let connection = self.connection()?;
        // The document must belong to the acting user.
        let doc = connection
            .query_row(
                "SELECT id, title, sha256 FROM documents WHERE id = ?1 AND user_id = ?2",
                params![document_id, user_id],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                    ))
                },
            )
            .optional()?
            .ok_or_else(|| SeraError::NotFound(format!("document {document_id}")))?;

        let total_chunks: i64 = connection.query_row(
            "SELECT COUNT(*) FROM chunks WHERE document_id = ?1",
            params![document_id],
            |r| r.get(0),
        )?;

        let chunk = connection
            .query_row(
                "SELECT id, page, ordinal, text FROM chunks
                 WHERE document_id = ?1 AND ordinal = ?2",
                params![document_id, chunk_idx],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, i64>(1)?,
                        row.get::<_, i64>(2)?,
                        row.get::<_, String>(3)?,
                    ))
                },
            )
            .optional()?
            .ok_or_else(|| {
                SeraError::NotFound(format!("chunk {chunk_idx} of document {document_id}"))
            })?;

        let preceding_text: String = connection
            .query_row(
                "SELECT text FROM chunks
                 WHERE document_id = ?1 AND ordinal = ?2",
                params![document_id, chunk_idx - 1],
                |row| row.get::<_, String>(0),
            )
            .optional()?
            .unwrap_or_default();
        let following_text: String = connection
            .query_row(
                "SELECT text FROM chunks
                 WHERE document_id = ?1 AND ordinal = ?2",
                params![document_id, chunk_idx + 1],
                |row| row.get::<_, String>(0),
            )
            .optional()?
            .unwrap_or_default();

        Ok(ChunkContext {
            document_id: doc.0,
            document_title: doc.1,
            document_sha256: doc.2,
            chunk_id: chunk.0,
            chunk_idx: chunk.2,
            page: chunk.1,
            text: chunk.3,
            preceding_text,
            following_text,
            total_chunks,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::doc_collections::{citation_handle, parse_citation_handle};

    fn store() -> Store {
        Store::open_in_memory(384).unwrap()
    }

    fn member(store: &Store, subject: &str) -> String {
        store
            .create_user(
                &format!("microsoft:{subject}"),
                &format!("{subject}@example.example"),
                subject,
            )
            .unwrap()
            .id
    }

    /// Insert a ready indexed document with `n` chunks for `user_id`.
    fn seed_document(store: &Store, user_id: &str, doc_id: &str, n: i64) {
        let connection = store.connection().unwrap();
        let now = now_string();
        connection
            .execute(
                "INSERT INTO documents(id, source_path, sha256, title, mime, pages, status, error, created_at, updated_at, user_id)
                 VALUES (?1, ?2, ?3, ?4, 'text/plain', 1, 'ready', NULL, ?5, ?5, ?6)",
                params![
                    doc_id,
                    format!("/tmp/{doc_id}.txt"),
                    format!("sha-{doc_id}"),
                    format!("Title {doc_id}"),
                    now,
                    user_id
                ],
            )
            .unwrap();
        for ordinal in 0..n {
            connection
                .execute(
                    "INSERT INTO chunks(id, document_id, page, ordinal, text, created_at)
                     VALUES (?1, ?2, 1, ?3, ?4, ?5)",
                    params![
                        format!("{doc_id}-chunk-{ordinal}"),
                        doc_id,
                        ordinal,
                        format!("chunk text {ordinal} of {doc_id}"),
                        now
                    ],
                )
                .unwrap();
        }
    }

    #[test]
    fn collection_crud_is_uid_scoped() {
        let store = store();
        let alice = member(&store, "alice");
        let bob = member(&store, "bob");

        let coll = store
            .create_collection(&alice, " Reports ", " quarterly ")
            .unwrap();
        assert_eq!(coll.name, "Reports");
        assert_eq!(coll.description, "quarterly");
        assert_eq!(coll.document_count, 0);

        // Bob cannot see, update, or delete Alice's collection.
        assert!(store.list_collections(&bob).unwrap().is_empty());
        assert!(store.get_collection(&bob, &coll.id).unwrap().is_none());
        assert!(
            store
                .update_collection(&bob, &coll.id, "Evil", "nope")
                .is_err()
        );
        assert!(!store.delete_collection(&bob, &coll.id).unwrap());

        // Duplicate names are rejected per user.
        assert!(store.create_collection(&alice, "Reports", "").is_err());
        // But the same name is fine for another user.
        assert!(store.create_collection(&bob, "Reports", "").is_ok());

        // Update works for the owner.
        let updated = store
            .update_collection(&alice, &coll.id, "Reports 2026", "updated")
            .unwrap();
        assert_eq!(updated.name, "Reports 2026");
        assert_eq!(updated.description, "updated");

        // Delete works for the owner.
        assert!(store.delete_collection(&alice, &coll.id).unwrap());
        assert!(store.get_collection(&alice, &coll.id).unwrap().is_none());
        assert!(!store.delete_collection(&alice, &coll.id).unwrap());
    }

    #[test]
    fn collection_name_and_description_are_validated() {
        let store = store();
        let alice = member(&store, "alice");
        assert!(store.create_collection(&alice, "", "").is_err());
        assert!(
            store
                .create_collection(&alice, &"n".repeat(121), "")
                .is_err()
        );
        assert!(
            store
                .create_collection(&alice, "ok", &"d".repeat(2001))
                .is_err()
        );
    }

    #[test]
    fn membership_requires_owned_collection_and_document() {
        let store = store();
        let alice = member(&store, "alice");
        let bob = member(&store, "bob");
        seed_document(&store, &alice, "doc-a", 3);
        seed_document(&store, &bob, "doc-b", 2);

        let coll = store.create_collection(&alice, "A", "").unwrap();

        // Alice can add her own document.
        assert!(
            store
                .add_document_to_collection(&alice, &coll.id, "doc-a")
                .unwrap()
        );
        // Adding again is a no-op returning false.
        assert!(
            !store
                .add_document_to_collection(&alice, &coll.id, "doc-a")
                .unwrap()
        );
        assert_eq!(
            store
                .get_collection(&alice, &coll.id)
                .unwrap()
                .unwrap()
                .document_count,
            1
        );

        // Alice cannot add Bob's document to her collection.
        assert!(
            store
                .add_document_to_collection(&alice, &coll.id, "doc-b")
                .is_err()
        );
        // Bob cannot add to Alice's collection.
        assert!(
            store
                .add_document_to_collection(&bob, &coll.id, "doc-b")
                .is_err()
        );
        // Bob cannot list Alice's collection documents.
        assert!(store.list_collection_documents(&bob, &coll.id).is_err());

        let members = store.list_collection_documents(&alice, &coll.id).unwrap();
        assert_eq!(members.len(), 1);
        assert_eq!(members[0].document_id, "doc-a");
        assert_eq!(members[0].document_title, "Title doc-a");

        let ids = store.collection_document_ids(&alice, &coll.id).unwrap();
        assert_eq!(ids, vec!["doc-a".to_owned()]);

        // Remove works for the owner only.
        assert!(
            !store
                .remove_document_from_collection(&bob, &coll.id, "doc-a")
                .unwrap()
        );
        assert!(
            store
                .remove_document_from_collection(&alice, &coll.id, "doc-a")
                .unwrap()
        );
        assert!(
            !store
                .remove_document_from_collection(&alice, &coll.id, "doc-a")
                .unwrap()
        );
        assert_eq!(
            store
                .get_collection(&alice, &coll.id)
                .unwrap()
                .unwrap()
                .document_count,
            0
        );
    }

    #[test]
    fn bot_collection_assignment_is_uid_scoped() {
        let store = store();
        let alice = member(&store, "alice");
        let bob = member(&store, "bob");
        let coll = store.create_collection(&alice, "A", "").unwrap();
        let bob_coll = store.create_collection(&bob, "B", "").unwrap();

        let assignment = store
            .assign_collection_to_bot(&alice, "main", &coll.id, true)
            .unwrap();
        assert!(assignment.strict);
        assert_eq!(assignment.bot_name, "main");

        // Re-assigning updates strict rather than duplicating.
        let updated = store
            .assign_collection_to_bot(&alice, "main", &coll.id, false)
            .unwrap();
        assert!(!updated.strict);

        let listed = store.list_bot_collections(&alice, "main").unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].collection_id, coll.id);
        assert_eq!(listed[0].collection_name, "A");
        assert!(!listed[0].strict);

        // Bob cannot see or remove Alice's assignment.
        assert!(store.list_bot_collections(&bob, "main").unwrap().is_empty());
        assert!(!store.remove_bot_collection(&bob, "main", &coll.id).unwrap());
        // Bob cannot assign Alice's collection to his bot.
        assert!(
            store
                .assign_collection_to_bot(&bob, "main", &coll.id, false)
                .is_err()
        );
        // Bob can assign his own collection.
        assert!(
            store
                .assign_collection_to_bot(&bob, "main", &bob_coll.id, true)
                .is_ok()
        );

        assert!(!store.bot_has_strict_collections(&alice, "main").unwrap());
        assert!(store.bot_has_strict_collections(&bob, "main").unwrap());

        assert!(
            store
                .remove_bot_collection(&alice, "main", &coll.id)
                .unwrap()
        );
        assert!(
            store
                .list_bot_collections(&alice, "main")
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn deleting_a_collection_cascades_members_and_assignments() {
        let store = store();
        let alice = member(&store, "alice");
        seed_document(&store, &alice, "doc-a", 2);
        let coll = store.create_collection(&alice, "A", "").unwrap();
        store
            .add_document_to_collection(&alice, &coll.id, "doc-a")
            .unwrap();
        store
            .assign_collection_to_bot(&alice, "main", &coll.id, true)
            .unwrap();

        assert!(store.delete_collection(&alice, &coll.id).unwrap());
        assert!(
            store
                .list_bot_collections(&alice, "main")
                .unwrap()
                .is_empty()
        );
        assert!(store.list_collection_documents(&alice, &coll.id).is_err());
    }

    #[test]
    fn chunk_context_returns_text_neighbours_page_and_hash() {
        let store = store();
        let alice = member(&store, "alice");
        let bob = member(&store, "bob");
        seed_document(&store, &alice, "doc-a", 3);

        let ctx = store.get_chunk_with_context(&alice, "doc-a", 1).unwrap();
        assert_eq!(ctx.document_id, "doc-a");
        assert_eq!(ctx.document_title, "Title doc-a");
        assert_eq!(ctx.document_sha256, "sha-doc-a");
        assert_eq!(ctx.chunk_idx, 1);
        assert_eq!(ctx.page, 1);
        assert_eq!(ctx.text, "chunk text 1 of doc-a");
        assert_eq!(ctx.preceding_text, "chunk text 0 of doc-a");
        assert_eq!(ctx.following_text, "chunk text 2 of doc-a");
        assert_eq!(ctx.total_chunks, 3);

        // Edge chunks have empty neighbours on the missing side.
        let first = store.get_chunk_with_context(&alice, "doc-a", 0).unwrap();
        assert_eq!(first.preceding_text, "");
        assert_eq!(first.following_text, "chunk text 1 of doc-a");
        let last = store.get_chunk_with_context(&alice, "doc-a", 2).unwrap();
        assert_eq!(last.following_text, "");

        // Out-of-range chunk and foreign document are NotFound.
        assert!(store.get_chunk_with_context(&alice, "doc-a", 99).is_err());
        assert!(store.get_chunk_with_context(&alice, "doc-a", -1).is_err());
        assert!(store.get_chunk_with_context(&bob, "doc-a", 0).is_err());
        assert!(
            store
                .get_chunk_with_context(&alice, "doc-missing", 0)
                .is_err()
        );
    }

    #[test]
    fn citation_handle_resolves_to_chunk_context() {
        let store = store();
        let alice = member(&store, "alice");
        seed_document(&store, &alice, "doc-a", 3);

        let handle = citation_handle("doc-a", 2);
        let parsed = parse_citation_handle(&handle).unwrap();
        let ctx = store
            .get_chunk_with_context(&alice, &parsed.document_id, parsed.chunk_idx)
            .unwrap();
        assert_eq!(ctx.text, "chunk text 2 of doc-a");
        assert_eq!(ctx.document_sha256, "sha-doc-a");
    }
}
