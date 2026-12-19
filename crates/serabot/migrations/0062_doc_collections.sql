-- Document collections & verifiable inline citations (0.75.4, Pillar 2).
--
-- Every row is UID-scoped: `doc_collections.user_id` owns the collection,
-- `doc_collection_members` joins a collection to one of the same user's
-- indexed documents, and `bot_collections` assigns a collection to one of
-- the same user's bots. No cross-user path exists.

CREATE TABLE IF NOT EXISTS doc_collections (
    id TEXT PRIMARY KEY,
    user_id TEXT NOT NULL REFERENCES users(id),
    name TEXT NOT NULL,
    description TEXT NOT NULL DEFAULT '',
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    UNIQUE(user_id, name)
);
CREATE INDEX IF NOT EXISTS idx_doc_collections_user
    ON doc_collections(user_id, updated_at DESC);

CREATE TABLE IF NOT EXISTS doc_collection_members (
    collection_id TEXT NOT NULL REFERENCES doc_collections(id) ON DELETE CASCADE,
    document_id TEXT NOT NULL REFERENCES documents(id) ON DELETE CASCADE,
    added_at TEXT NOT NULL,
    PRIMARY KEY (collection_id, document_id)
);
CREATE INDEX IF NOT EXISTS idx_doc_collection_members_document
    ON doc_collection_members(document_id);

CREATE TABLE IF NOT EXISTS bot_collections (
    user_id TEXT NOT NULL REFERENCES users(id),
    bot_name TEXT NOT NULL,
    collection_id TEXT NOT NULL REFERENCES doc_collections(id) ON DELETE CASCADE,
    strict INTEGER NOT NULL DEFAULT 0,
    added_at TEXT NOT NULL,
    PRIMARY KEY (user_id, bot_name, collection_id)
);
CREATE INDEX IF NOT EXISTS idx_bot_collections_collection
    ON bot_collections(collection_id);
