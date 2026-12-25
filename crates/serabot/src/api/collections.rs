//! Per-user document collections & citation HTTP endpoints (`/v1/collections/*`,
//! `/v1/documents/{id}/chunks/{idx}`, `/v1/documents/{id}/quality`) — 0.75.4 Pillar 2.
//!
//! Every route is strictly UID-scoped (`ActingUser.id`) and every mutation is
//! audited. Collection-scoped RAG search is available to turns through the
//! store methods in `store_doc_collections.rs`; these routes expose collection
//! management and citation resolution to the desktop and mobile clients.

use super::*;
use crate::doc_collections::{validate_collection_description, validate_collection_name};

pub(super) fn routes() -> Router<Arc<ApiState>> {
    Router::new()
        .route(
            "/v1/collections",
            get(list_collections).post(create_collection),
        )
        .route(
            "/v1/collections/{id}",
            put(update_collection).delete(delete_collection),
        )
        .route(
            "/v1/collections/{id}/documents",
            get(list_collection_documents).post(add_collection_document),
        )
        .route(
            "/v1/collections/{id}/documents/{doc_id}",
            delete(remove_collection_document),
        )
        .route(
            "/v1/collections/{id}/bots/{bot_name}",
            put(assign_bot_collection),
        )
        .route(
            "/v1/collections/{id}/bots/{bot_name}/remove",
            post(remove_bot_collection),
        )
        .route(
            "/v1/bots/{bot_name}/collections",
            get(list_bot_collections),
        )
        .route("/v1/documents/{id}/chunks/{idx}", get(get_document_chunk))
        .route("/v1/documents/{id}/quality", get(get_document_quality))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct CollectionInput {
    name: String,
    #[serde(default)]
    description: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct AddDocumentInput {
    document_id: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct AssignBotInput {
    #[serde(default)]
    strict: bool,
}

/// `GET /v1/collections` — list the acting user's collections.
async fn list_collections(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
) -> Result<Json<Value>> {
    let collections = state.store.list_collections(&user.id)?;
    Ok(Json(json!({ "collections": collections })))
}

/// `POST /v1/collections` — create a collection.
async fn create_collection(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
    Json(body): Json<CollectionInput>,
) -> Result<(StatusCode, Json<Value>)> {
    let collection = state
        .store
        .create_collection(&user.id, &body.name, &body.description)?;
    state.store.record_audit(
        &user.id,
        "collection.created",
        None,
        None,
        None,
        None,
        Some(state.runtime.policy_version()),
        Some(&json!({
            "id": collection.id,
            "name": collection.name,
        })),
    )?;
    Ok((
        StatusCode::CREATED,
        Json(json!({ "collection": collection })),
    ))
}

/// `PUT /v1/collections/{id}` — update a collection's name/description.
async fn update_collection(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
    Path(id): Path<String>,
    Json(body): Json<CollectionInput>,
) -> Result<Json<Value>> {
    crate::util::validate_id(&id)?;
    let name = validate_collection_name(&body.name)?;
    let description = validate_collection_description(&body.description)?;
    let collection = state
        .store
        .update_collection(&user.id, &id, &name, &description)?;
    state.store.record_audit(
        &user.id,
        "collection.updated",
        None,
        None,
        None,
        None,
        Some(state.runtime.policy_version()),
        Some(&json!({
            "id": collection.id,
            "name": collection.name,
        })),
    )?;
    Ok(Json(json!({ "collection": collection })))
}

/// `DELETE /v1/collections/{id}` — delete a collection (memberships and bot
/// assignments cascade).
async fn delete_collection(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
    Path(id): Path<String>,
) -> Result<Json<Value>> {
    crate::util::validate_id(&id)?;
    let deleted = state.store.delete_collection(&user.id, &id)?;
    if !deleted {
        return Err(SeraError::NotFound(format!("collection {id}")));
    }
    state.store.record_audit(
        &user.id,
        "collection.deleted",
        None,
        None,
        None,
        None,
        Some(state.runtime.policy_version()),
        Some(&json!({ "id": id })),
    )?;
    Ok(Json(json!({ "deleted": true })))
}

/// `GET /v1/collections/{id}/documents` — list the documents in a collection.
async fn list_collection_documents(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
    Path(id): Path<String>,
) -> Result<Json<Value>> {
    crate::util::validate_id(&id)?;
    let documents = state.store.list_collection_documents(&user.id, &id)?;
    Ok(Json(json!({ "documents": documents })))
}

/// `POST /v1/collections/{id}/documents` — add one of the acting user's
/// indexed documents to a collection.
async fn add_collection_document(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
    Path(id): Path<String>,
    Json(body): Json<AddDocumentInput>,
) -> Result<Json<Value>> {
    crate::util::validate_id(&id)?;
    crate::util::validate_id(&body.document_id)?;
    let added = state
        .store
        .add_document_to_collection(&user.id, &id, &body.document_id)?;
    state.store.record_audit(
        &user.id,
        "collection.document_added",
        None,
        None,
        None,
        None,
        Some(state.runtime.policy_version()),
        Some(&json!({
            "collection_id": id,
            "document_id": body.document_id,
            "added": added,
        })),
    )?;
    Ok(Json(json!({ "added": added })))
}

/// `DELETE /v1/collections/{id}/documents/{doc_id}` — remove a document from a
/// collection.
async fn remove_collection_document(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
    Path((id, doc_id)): Path<(String, String)>,
) -> Result<Json<Value>> {
    crate::util::validate_id(&id)?;
    crate::util::validate_id(&doc_id)?;
    let removed = state
        .store
        .remove_document_from_collection(&user.id, &id, &doc_id)?;
    if !removed {
        return Err(SeraError::NotFound(format!(
            "document {doc_id} in collection {id}"
        )));
    }
    state.store.record_audit(
        &user.id,
        "collection.document_removed",
        None,
        None,
        None,
        None,
        Some(state.runtime.policy_version()),
        Some(&json!({
            "collection_id": id,
            "document_id": doc_id,
        })),
    )?;
    Ok(Json(json!({ "removed": true })))
}

/// `GET /v1/bots/{bot_name}/collections` — list every collection assigned to
/// one of the acting user's bots (0.75.6: moved off
/// `/v1/collections/{id}/bots/{bot_name}`, whose `{id}` path param was
/// ignored — the route lists all of the bot's assignments, not one
/// collection's).
async fn list_bot_collections(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
    Path(bot_name): Path<String>,
) -> Result<Json<Value>> {
    let assignments = state.store.list_bot_collections(&user.id, &bot_name)?;
    Ok(Json(json!({ "assignments": assignments })))
}

/// `PUT /v1/collections/{id}/bots/{bot_name}` — assign a collection to a bot.
async fn assign_bot_collection(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
    Path((id, bot_name)): Path<(String, String)>,
    Json(body): Json<AssignBotInput>,
) -> Result<Json<Value>> {
    crate::util::validate_id(&id)?;
    let assignment = state
        .store
        .assign_collection_to_bot(&user.id, &bot_name, &id, body.strict)?;
    state.store.record_audit(
        &user.id,
        "collection.bot_assigned",
        None,
        None,
        None,
        None,
        Some(state.runtime.policy_version()),
        Some(&json!({
            "collection_id": id,
            "bot_name": bot_name,
            "strict": body.strict,
        })),
    )?;
    Ok(Json(json!({ "assignment": assignment })))
}

/// `POST /v1/collections/{id}/bots/{bot_name}/remove` — remove a bot assignment.
async fn remove_bot_collection(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
    Path((id, bot_name)): Path<(String, String)>,
) -> Result<Json<Value>> {
    crate::util::validate_id(&id)?;
    let removed = state
        .store
        .remove_bot_collection(&user.id, &bot_name, &id)?;
    if !removed {
        return Err(SeraError::NotFound(format!(
            "collection {id} assigned to bot {bot_name}"
        )));
    }
    state.store.record_audit(
        &user.id,
        "collection.bot_unassigned",
        None,
        None,
        None,
        None,
        Some(state.runtime.policy_version()),
        Some(&json!({
            "collection_id": id,
            "bot_name": bot_name,
        })),
    )?;
    Ok(Json(json!({ "removed": true })))
}

/// `GET /v1/documents/{id}/chunks/{idx}` — resolve one chunk with its
/// surrounding context, page number, and the document's SHA-256 source hash.
/// This is the verification endpoint behind `[cite:<doc_id>:<chunk_idx>]`
/// handles.
async fn get_document_chunk(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
    Path((id, idx)): Path<(String, String)>,
) -> Result<Json<Value>> {
    crate::util::validate_id(&id)?;
    let chunk_idx: i64 = idx
        .parse()
        .map_err(|_| SeraError::Validation("invalid chunk index".into()))?;
    let chunk = state
        .store
        .get_chunk_with_context(&user.id, &id, chunk_idx)?;
    Ok(Json(json!({ "chunk": chunk })))
}

/// `GET /v1/documents/{id}/quality` — OCR & chunk quality diagnostics for one
/// of the acting user's indexed documents: per-page character counts, image
/// ratio, and low-density / scanned-page flags.
async fn get_document_quality(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
    Path(id): Path<String>,
) -> Result<Json<Value>> {
    crate::util::validate_id(&id)?;
    let report = crate::documents::document_quality_report(&state.store, &user.id, &id)?;
    Ok(Json(json!({ "quality": report })))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::tests::{app_with_policy, mint_for, read_json, request_with_token};
    use tower::ServiceExt;

    fn seed_document(store: &Store, user_id: &str, doc_id: &str, chunks: i64) {
        let connection = store.connection().unwrap();
        let now = crate::store::now_string();
        connection
            .execute(
                "INSERT INTO documents(id, source_path, sha256, title, mime, pages, status, error, created_at, updated_at, user_id)
                 VALUES (?1, ?2, ?3, ?4, 'text/plain', 1, 'ready', NULL, ?5, ?5, ?6)",
                rusqlite::params![
                    doc_id,
                    format!("/tmp/{doc_id}.txt"),
                    format!("sha-{doc_id}"),
                    format!("Title {doc_id}"),
                    now,
                    user_id
                ],
            )
            .unwrap();
        for ordinal in 0..chunks {
            connection
                .execute(
                    "INSERT INTO chunks(id, document_id, page, ordinal, text, created_at)
                     VALUES (?1, ?2, 1, ?3, ?4, ?5)",
                    rusqlite::params![
                        format!("{doc_id}-c{ordinal}"),
                        doc_id,
                        ordinal,
                        format!("chunk text {ordinal} of {doc_id} with enough characters to not be low density"),
                        now
                    ],
                )
                .unwrap();
        }
    }

    #[tokio::test]
    async fn collections_crud_and_membership_are_uid_scoped() {
        let (app, _config, store) =
            app_with_policy(true, crate::policy::Policy::from_text("TopSecret"));
        let alice = store
            .create_user("sub-coll-a", "colla@example.example", "Alice")
            .unwrap();
        let bob = store
            .create_user("sub-coll-b", "collb@example.example", "Bob")
            .unwrap();
        let alice_tok = mint_for(&store, &alice.id, "coll-a");
        let bob_tok = mint_for(&store, &bob.id, "coll-b");
        seed_document(&store, &alice.id, "doc-alice", 2);
        seed_document(&store, &bob.id, "doc-bob", 2);

        // Alice creates a collection.
        let resp = app
            .clone()
            .oneshot(request_with_token(
                "POST",
                "/v1/collections",
                &alice_tok,
                Some(json!({"name": "Reports", "description": "quarterly"})),
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::CREATED);
        let body = read_json(resp).await;
        let coll_id = body["collection"]["id"].as_str().unwrap().to_owned();
        assert_eq!(body["collection"]["name"], "Reports");

        // Bob sees no collections and cannot touch Alice's.
        let bob_list = app
            .clone()
            .oneshot(request_with_token("GET", "/v1/collections", &bob_tok, None))
            .await
            .unwrap();
        assert!(
            read_json(bob_list).await["collections"]
                .as_array()
                .unwrap()
                .is_empty()
        );

        let bob_del = app
            .clone()
            .oneshot(request_with_token(
                "DELETE",
                &format!("/v1/collections/{coll_id}"),
                &bob_tok,
                None,
            ))
            .await
            .unwrap();
        assert_eq!(bob_del.status(), StatusCode::NOT_FOUND);

        // Alice adds her own document; cannot add Bob's.
        let add = app
            .clone()
            .oneshot(request_with_token(
                "POST",
                &format!("/v1/collections/{coll_id}/documents"),
                &alice_tok,
                Some(json!({"document_id": "doc-alice"})),
            ))
            .await
            .unwrap();
        assert_eq!(add.status(), StatusCode::OK);
        assert_eq!(read_json(add).await["added"], true);

        let add_foreign = app
            .clone()
            .oneshot(request_with_token(
                "POST",
                &format!("/v1/collections/{coll_id}/documents"),
                &alice_tok,
                Some(json!({"document_id": "doc-bob"})),
            ))
            .await
            .unwrap();
        assert_eq!(add_foreign.status(), StatusCode::NOT_FOUND);

        // List membership.
        let docs = app
            .clone()
            .oneshot(request_with_token(
                "GET",
                &format!("/v1/collections/{coll_id}/documents"),
                &alice_tok,
                None,
            ))
            .await
            .unwrap();
        let docs_json = read_json(docs).await;
        assert_eq!(docs_json["documents"].as_array().unwrap().len(), 1);
        assert_eq!(docs_json["documents"][0]["document_id"], "doc-alice");

        // Update.
        let upd = app
            .clone()
            .oneshot(request_with_token(
                "PUT",
                &format!("/v1/collections/{coll_id}"),
                &alice_tok,
                Some(json!({"name": "Reports 2026", "description": "updated"})),
            ))
            .await
            .unwrap();
        assert_eq!(upd.status(), StatusCode::OK);
        assert_eq!(read_json(upd).await["collection"]["name"], "Reports 2026");

        // Remove document, then delete collection.
        let rm = app
            .clone()
            .oneshot(request_with_token(
                "DELETE",
                &format!("/v1/collections/{coll_id}/documents/doc-alice"),
                &alice_tok,
                None,
            ))
            .await
            .unwrap();
        assert_eq!(rm.status(), StatusCode::OK);

        let del = app
            .clone()
            .oneshot(request_with_token(
                "DELETE",
                &format!("/v1/collections/{coll_id}"),
                &alice_tok,
                None,
            ))
            .await
            .unwrap();
        assert_eq!(del.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn bot_assignment_and_chunk_context_routes() {
        let (app, _config, store) =
            app_with_policy(true, crate::policy::Policy::from_text("TopSecret"));
        let alice = store
            .create_user("sub-coll-c", "collc@example.example", "Alice")
            .unwrap();
        let bob = store
            .create_user("sub-coll-d", "colld@example.example", "Bob")
            .unwrap();
        let alice_tok = mint_for(&store, &alice.id, "coll-c");
        let bob_tok = mint_for(&store, &bob.id, "coll-d");
        seed_document(&store, &alice.id, "doc-alice", 3);

        let coll = store.create_collection(&alice.id, "A", "").unwrap();

        // Assign to bot.
        let assign = app
            .clone()
            .oneshot(request_with_token(
                "PUT",
                &format!("/v1/collections/{}/bots/main", coll.id),
                &alice_tok,
                Some(json!({"strict": true})),
            ))
            .await
            .unwrap();
        assert_eq!(assign.status(), StatusCode::OK);
        assert_eq!(read_json(assign).await["assignment"]["strict"], true);

        // Bob cannot assign Alice's collection.
        let bob_assign = app
            .clone()
            .oneshot(request_with_token(
                "PUT",
                &format!("/v1/collections/{}/bots/main", coll.id),
                &bob_tok,
                Some(json!({"strict": false})),
            ))
            .await
            .unwrap();
        assert_eq!(bob_assign.status(), StatusCode::NOT_FOUND);

        // List bot collections.
        let list = app
            .clone()
            .oneshot(request_with_token(
                "GET",
                "/v1/bots/main/collections",
                &alice_tok,
                None,
            ))
            .await
            .unwrap();
        assert_eq!(list.status(), StatusCode::OK);
        assert_eq!(
            read_json(list).await["assignments"]
                .as_array()
                .unwrap()
                .len(),
            1
        );

        // Chunk context: Alice can read her own chunk; Bob cannot.
        let chunk = app
            .clone()
            .oneshot(request_with_token(
                "GET",
                "/v1/documents/doc-alice/chunks/1",
                &alice_tok,
                None,
            ))
            .await
            .unwrap();
        assert_eq!(chunk.status(), StatusCode::OK);
        let chunk_json = read_json(chunk).await;
        assert_eq!(chunk_json["chunk"]["chunk_idx"], 1);
        assert_eq!(chunk_json["chunk"]["document_sha256"], "sha-doc-alice");
        assert_eq!(chunk_json["chunk"]["total_chunks"], 3);
        assert!(
            chunk_json["chunk"]["text"]
                .as_str()
                .unwrap()
                .contains("chunk text 1")
        );

        let bob_chunk = app
            .clone()
            .oneshot(request_with_token(
                "GET",
                "/v1/documents/doc-alice/chunks/1",
                &bob_tok,
                None,
            ))
            .await
            .unwrap();
        assert_eq!(bob_chunk.status(), StatusCode::NOT_FOUND);

        // Quality report.
        let quality = app
            .clone()
            .oneshot(request_with_token(
                "GET",
                "/v1/documents/doc-alice/quality",
                &alice_tok,
                None,
            ))
            .await
            .unwrap();
        assert_eq!(quality.status(), StatusCode::OK);
        let q = read_json(quality).await;
        assert_eq!(q["quality"]["total_chunks"], 3);
        assert_eq!(q["quality"]["likely_scanned"], false);

        let bob_quality = app
            .clone()
            .oneshot(request_with_token(
                "GET",
                "/v1/documents/doc-alice/quality",
                &bob_tok,
                None,
            ))
            .await
            .unwrap();
        assert_eq!(bob_quality.status(), StatusCode::NOT_FOUND);
    }
}
