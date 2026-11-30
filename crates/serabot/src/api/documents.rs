//! Per-user RAG indexed documents management API (`/v1/documents/*`).
//!
//! Every route is strictly UID-scoped (`ActingUser.id`) and audited.

use axum::body::Body;
use axum::extract::DefaultBodyLimit;

use super::*;

const MAX_DOCUMENT_UPLOAD_BYTES: usize = 50 * 1024 * 1024;

pub(super) fn routes() -> Router<Arc<ApiState>> {
    Router::new()
        .route("/v1/documents/upload", post(upload_document))
        .layer(DefaultBodyLimit::max(MAX_DOCUMENT_UPLOAD_BYTES + 4096))
        .layer(RequestBodyLimitLayer::new(MAX_DOCUMENT_UPLOAD_BYTES + 4096))
        .route("/v1/documents", get(list_documents))
        .route("/v1/documents/{id}", delete(delete_document))
        .route("/v1/documents/{id}/reindex", post(reindex_document))
}

/// `GET /v1/documents` — list all indexed RAG documents owned by the acting user.
async fn list_documents(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
) -> Result<Json<Value>> {
    let docs = state.store.list_indexed_documents(&user.id)?;
    let items: Vec<Value> = docs
        .into_iter()
        .map(|doc| {
            json!({
                "id": doc.id,
                "source_path": doc.source_path,
                "sha256": doc.sha256,
                "title": doc.title,
                "mime": doc.mime,
                "pages": doc.pages,
                "status": doc.status,
                "error": doc.error,
                "chunk_count": doc.chunk_count,
                "created_at": doc.created_at,
                "updated_at": doc.updated_at,
            })
        })
        .collect();
    Ok(Json(json!({ "documents": items })))
}

/// `POST /v1/documents/upload` — raw body + `X-Filename` saved into the user's
/// inbox and ingested into the per-user RAG index.
async fn upload_document(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
    headers: HeaderMap,
    body: Body,
) -> Response {
    let raw_name = headers
        .get("x-filename")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|v| !v.is_empty());
    let Some(raw_name) = raw_name else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"error": "X-Filename header is required", "code": "validation"})),
        )
            .into_response();
    };
    let clean_name = crate::util::sanitize_filename(raw_name);
    if clean_name.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"error": "invalid filename", "code": "validation"})),
        )
            .into_response();
    }
    if let Err(err) = state.runtime.scan_owner_output(&user.id, &clean_name) {
        return err.into_response();
    }
    let bytes = match axum::body::to_bytes(body, MAX_DOCUMENT_UPLOAD_BYTES).await {
        Ok(b) => b,
        Err(_) => {
            return (
                StatusCode::PAYLOAD_TOO_LARGE,
                Json(
                    json!({"error": "document exceeds 50 MiB limit", "code": "payload_too_large"}),
                ),
            )
                .into_response();
        }
    };
    if bytes.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"error": "document is empty", "code": "validation"})),
        )
            .into_response();
    }
    let inbox_dir = match crate::user_inbox::dir(&state.config, &user.id) {
        Ok(dir) => dir,
        Err(err) => return err.into_response(),
    };
    if let Err(err) = tokio::fs::create_dir_all(&inbox_dir).await {
        return SeraError::Internal(err.to_string()).into_response();
    }
    let target = inbox_dir.join(&clean_name);
    if let Err(err) = tokio::fs::write(&target, &bytes).await {
        return SeraError::Internal(err.to_string()).into_response();
    }
    let embedder = crate::embeddings::LazyEmbedder::new(
        &state.config.embeddings,
        state.config.path(&state.config.embeddings.cache_dir),
    );
    match crate::documents::ingest_file(
        &state.store,
        &user.id,
        &embedder,
        &target,
        &state.config.documents,
        Some(&state.config),
    )
    .await
    {
        Ok(result) => {
            let _ = state.store.record_audit(
                &user.id,
                "document.uploaded",
                None,
                None,
                None,
                None,
                Some(state.runtime.policy_version()),
                Some(&json!({
                    "document_id": result.document_id,
                    "filename": clean_name,
                    "pages": result.pages,
                    "chunks": result.chunks,
                })),
            );
            (
                StatusCode::CREATED,
                Json(json!({
                    "document_id": result.document_id,
                    "pages": result.pages,
                    "chunks": result.chunks,
                    "deduplicated": result.duplicate,
                })),
            )
                .into_response()
        }
        Err(err) => err.into_response(),
    }
}

/// `DELETE /v1/documents/{id}` — remove one indexed document belonging to the acting user.
async fn delete_document(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
    Path(id): Path<String>,
) -> Result<Json<Value>> {
    if id.trim().is_empty() || id.len() > 128 {
        return Err(SeraError::Validation("invalid document id".into()));
    }
    if !state.store.delete_indexed_document(&user.id, &id)? {
        return Err(SeraError::NotFound(format!("document {id}")));
    }
    state.store.record_audit(
        &user.id,
        "document.deleted",
        None,
        None,
        None,
        None,
        Some(state.runtime.policy_version()),
        Some(&json!({"document_id": id})),
    )?;
    Ok(Json(json!({"deleted": id})))
}

/// `POST /v1/documents/{id}/reindex` — re-ingest an indexed document from its
/// stored source path inside the acting user's inbox.
async fn reindex_document(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
    Path(id): Path<String>,
) -> Result<Json<Value>> {
    let docs = state.store.list_indexed_documents(&user.id)?;
    let doc = docs
        .into_iter()
        .find(|d| d.id == id)
        .ok_or_else(|| SeraError::NotFound(format!("document {id}")))?;
    let path = std::path::PathBuf::from(&doc.source_path);
    if !path.is_file() {
        return Err(SeraError::NotFound(format!(
            "source file for document {id} is no longer on disk"
        )));
    }
    let _ = state.store.delete_indexed_document(&user.id, &id)?;
    let embedder = crate::embeddings::LazyEmbedder::new(
        &state.config.embeddings,
        state.config.path(&state.config.embeddings.cache_dir),
    );
    let result = crate::documents::ingest_file(
        &state.store,
        &user.id,
        &embedder,
        &path,
        &state.config.documents,
        Some(&state.config),
    )
    .await?;
    state.store.record_audit(
        &user.id,
        "document.reindexed",
        None,
        None,
        None,
        None,
        Some(state.runtime.policy_version()),
        Some(&json!({
            "old_document_id": id,
            "document_id": result.document_id,
            "chunks": result.chunks,
        })),
    )?;
    Ok(Json(json!({
        "document_id": result.document_id,
        "pages": result.pages,
        "chunks": result.chunks,
    })))
}
