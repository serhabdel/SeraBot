//! Workspace portability & storage health endpoints (0.75.4, Pillar 5).
//!
//! - `GET  /v1/workspace/bundle`  — export the acting user's workspace as a
//!   signed ZIP download (manifest + `MANIFEST.sha256`). Secrets, credentials
//!   and vault contents are structurally excluded.
//! - `POST /v1/workspace/import`  — import a bundle ZIP (raw body) with a
//!   `?mode=skip|rename|overwrite` conflict-resolution flag. The manifest
//!   signature is verified before any row is applied.
//! - `GET  /v1/workspace/exports` — the acting user's export history.
//! - `GET  /v1/ops/storage`       — storage health (owner only): SQLite page
//!   count, WAL backlog, last backup and test-restore status.
//! - `POST /v1/ops/backup-now`    — trigger an immediate backup (owner only).

use super::*;
use crate::workspace_bundle::{self, ConflictMode};

pub fn routes() -> Router<Arc<ApiState>> {
    Router::new()
        .route("/v1/workspace/bundle", get(export_bundle))
        .route("/v1/workspace/import", post(import_bundle))
        .route("/v1/workspace/exports", get(list_exports))
        .route("/v1/ops/storage", get(storage_health))
        .route("/v1/ops/backup-now", post(backup_now))
}

/// `GET /v1/workspace/bundle`: export the acting user's workspace as a signed
/// ZIP download. The manifest carries the display name, never the user id.
pub(super) async fn export_bundle(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
) -> Result<Response> {
    let display_name = state
        .store
        .get_user(&user.id)?
        .map(|u| u.display_name)
        .unwrap_or_else(|| "member".to_string());
    let dir = workspace_bundle::export_dir(&state.config);
    let outcome = workspace_bundle::export_workspace(&state.store, &user.id, &display_name, &dir)?;
    state.store.record_audit(
        &user.id,
        "workspace.exported",
        None,
        None,
        None,
        None,
        Some(state.runtime.policy_version()),
        Some(&json!({
            "sha256": outcome.sha256,
            "size_bytes": outcome.size_bytes,
            "bots": outcome.manifest.bots.as_array().map_or(0, Vec::len),
            "memories": outcome.manifest.memories.as_array().map_or(0, Vec::len),
        })),
    )?;
    let filename = format!(
        "serabot-workspace-{}.zip",
        chrono::Utc::now().format("%Y%m%dT%H%M%SZ")
    );
    Ok((
        [
            ("content-type", "application/zip"),
            ("x-content-type-options", "nosniff"),
            (
                "content-disposition",
                &format!("attachment; filename=\"{filename}\""),
            ),
        ],
        Body::from(outcome.zip_bytes),
    )
        .into_response())
}

/// `POST /v1/workspace/import?mode=skip|rename|overwrite`: import a workspace
/// bundle ZIP sent as the raw request body. The manifest SHA-256 signature is
/// verified before any change is applied; a mismatch rejects the whole bundle.
pub(super) async fn import_bundle(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
    Query(query): Query<std::collections::HashMap<String, String>>,
    body: axum::body::Bytes,
) -> Result<Json<Value>> {
    let mode = ConflictMode::parse(query.get("mode").map(String::as_str));
    if body.is_empty() {
        return Err(SeraError::Validation(
            "request body must be the workspace bundle ZIP".into(),
        ));
    }
    let report = workspace_bundle::import_workspace(&state.store, &user.id, &body, mode)?;
    state.store.record_audit(
        &user.id,
        "workspace.imported",
        None,
        None,
        None,
        None,
        Some(state.runtime.policy_version()),
        Some(&json!({
            "mode": format!("{mode:?}").to_lowercase(),
            "imported": report.imported,
            "skipped": report.skipped,
            "renamed": report.renamed,
            "overwritten": report.overwritten,
        })),
    )?;
    Ok(Json(json!({
        "imported": report.imported,
        "skipped": report.skipped,
        "renamed": report.renamed,
        "overwritten": report.overwritten,
        "collections": report.collections_touched,
    })))
}

/// `GET /v1/workspace/exports`: the acting user's export history, newest first.
pub(super) async fn list_exports(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
) -> Result<Json<Value>> {
    let exports = state.store.list_workspace_bundle_exports(&user.id, 50)?;
    Ok(Json(json!({ "exports": exports })))
}

/// `GET /v1/ops/storage` (owner only): storage health of the server's single
/// SQLite/WAL database plus the last backup and test-restore status.
pub(super) async fn storage_health(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
) -> Result<Json<Value>> {
    require_admin(&user)?;
    let health = crate::ops::collect_storage_health(&state.store)?;
    state.store.record_audit(
        &user.id,
        "ops.storage_checked",
        None,
        None,
        None,
        None,
        None,
        Some(&json!({
            "page_count": health.page_count,
            "wal_frames": health.wal_frames,
        })),
    )?;
    Ok(Json(serde_json::to_value(health).unwrap_or(json!({}))))
}

/// `POST /v1/ops/backup-now` (owner only): trigger an immediate age-encrypted
/// backup with test restore. Runs in the background; poll `GET /v1/ops/storage`
/// or `GET /v1/admin/backups` for the result.
pub(super) async fn backup_now(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
) -> Result<Json<Value>> {
    require_admin(&user)?;
    let ops = state
        .ops
        .clone()
        .ok_or_else(|| SeraError::Validation("backups are not running on this server".into()))?;
    if ops.backup_in_progress() {
        return Err(SeraError::InvalidState(
            "a backup is already running".into(),
        ));
    }
    state.store.record_audit(
        &user.id,
        "ops.backup_now",
        None,
        None,
        None,
        None,
        None,
        None,
    )?;
    tokio::spawn(async move {
        if let Err(error) = ops.run_backup("manual-api").await {
            tracing::warn!(%error, "manual backup did not run");
        }
    });
    Ok(Json(json!({
        "started": true,
        "in_progress": true,
    })))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::tests::{app_with_policy, mint_for, read_json, request_with_token};
    use tower::ServiceExt;

    fn seed_alice(store: &Store, user_id: &str) {
        store
            .upsert_bot(
                user_id,
                "main",
                &json!({
                    "name": "main",
                    "title": "Main",
                    "system_prompt": "Helpful.",
                    "tools": ["recall_memory"],
                    "enabled": true
                }),
                "Helpful.",
                true,
            )
            .unwrap();
        store
            .insert_user_skill(user_id, "sk", "Skill", "Desc", "# Body")
            .unwrap();
    }

    #[tokio::test]
    async fn workspace_export_downloads_signed_zip_and_lists_history() {
        let (app, _config, store) = app_with_policy(true, crate::policy::Policy::empty());
        let alice = store
            .create_user("sub-ws-a", "wsa@example.example", "Alice")
            .unwrap();
        let bob = store
            .create_user("sub-ws-b", "wsb@example.example", "Bob")
            .unwrap();
        let alice_tok = mint_for(&store, &alice.id, "ws-a");
        let bob_tok = mint_for(&store, &bob.id, "ws-b");
        seed_alice(&store, &alice.id);

        // Export: returns a ZIP download.
        let resp = app
            .clone()
            .oneshot(request_with_token(
                "GET",
                "/v1/workspace/bundle",
                &alice_tok,
                None,
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(
            resp.headers()
                .get("content-type")
                .and_then(|v| v.to_str().ok())
                .unwrap_or(""),
            "application/zip"
        );
        let body = axum::body::to_bytes(resp.into_body(), 64 * 1024 * 1024)
            .await
            .unwrap();
        // The ZIP verifies and carries the display name, not the user id.
        let manifest = workspace_bundle::read_bundle_zip(&body).unwrap();
        assert_eq!(manifest.display_name, "Alice");
        assert!(!manifest.display_name.contains(&alice.id));
        assert_eq!(manifest.bots.as_array().unwrap().len(), 1);

        // History lists the export for Alice only.
        let resp = app
            .clone()
            .oneshot(request_with_token(
                "GET",
                "/v1/workspace/exports",
                &alice_tok,
                None,
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let json = read_json(resp).await;
        assert_eq!(json["exports"].as_array().unwrap().len(), 1);

        let resp = app
            .clone()
            .oneshot(request_with_token(
                "GET",
                "/v1/workspace/exports",
                &bob_tok,
                None,
            ))
            .await
            .unwrap();
        let json = read_json(resp).await;
        assert!(json["exports"].as_array().unwrap().is_empty());
    }

    #[tokio::test]
    async fn workspace_import_round_trip_and_uid_isolation() {
        let (app, _config, store) = app_with_policy(true, crate::policy::Policy::empty());
        let alice = store
            .create_user("sub-ws-ia", "wsia@example.example", "Alice")
            .unwrap();
        let bob = store
            .create_user("sub-ws-ib", "wsib@example.example", "Bob")
            .unwrap();
        let alice_tok = mint_for(&store, &alice.id, "ws-ia");
        let bob_tok = mint_for(&store, &bob.id, "ws-ib");
        seed_alice(&store, &alice.id);

        // Alice exports.
        let resp = app
            .clone()
            .oneshot(request_with_token(
                "GET",
                "/v1/workspace/bundle",
                &alice_tok,
                None,
            ))
            .await
            .unwrap();
        let zip_bytes = axum::body::to_bytes(resp.into_body(), 64 * 1024 * 1024)
            .await
            .unwrap();

        // Bob imports Alice's bundle into his own workspace.
        let req = Request::builder()
            .method("POST")
            .uri("/v1/workspace/import?mode=skip")
            .header("authorization", format!("Bearer {bob_tok}"))
            .header("content-type", "application/zip")
            .body(Body::from(zip_bytes.clone()))
            .unwrap();
        let resp = app.clone().oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let json = read_json(resp).await;
        assert!(json["imported"].as_u64().unwrap() >= 2);

        // Bob now has his own copies; Alice's rows are unchanged.
        assert_eq!(store.list_bots(&bob.id).unwrap().len(), 1);
        assert_eq!(store.list_bots(&alice.id).unwrap().len(), 1);

        // Re-import with skip: everything conflicts, nothing changes.
        let req = Request::builder()
            .method("POST")
            .uri("/v1/workspace/import?mode=skip")
            .header("authorization", format!("Bearer {bob_tok}"))
            .header("content-type", "application/zip")
            .body(Body::from(zip_bytes.clone()))
            .unwrap();
        let resp = app.clone().oneshot(req).await.unwrap();
        let json = read_json(resp).await;
        assert_eq!(json["imported"].as_u64().unwrap(), 0);
        assert!(json["skipped"].as_u64().unwrap() >= 2);
        assert_eq!(store.list_bots(&bob.id).unwrap().len(), 1);

        // A tampered bundle is rejected with a validation error.
        let mut tampered = zip_bytes.to_vec();
        if let Some(last) = tampered.last_mut() {
            *last ^= 0xFF;
        }
        let req = Request::builder()
            .method("POST")
            .uri("/v1/workspace/import")
            .header("authorization", format!("Bearer {bob_tok}"))
            .header("content-type", "application/zip")
            .body(Body::from(tampered))
            .unwrap();
        let resp = app.clone().oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::UNPROCESSABLE_ENTITY);
    }

    #[tokio::test]
    async fn storage_health_is_admin_gated() {
        let (app, _config, store) = app_with_policy(true, crate::policy::Policy::empty());
        let admin_id = store.admin_user_id().unwrap();
        let member = store
            .create_user("sub-ws-m", "wsm@example.example", "Member")
            .unwrap();
        let admin_tok = mint_for(&store, &admin_id, "ws-admin");
        let member_tok = mint_for(&store, &member.id, "ws-member");

        // Member is forbidden.
        let resp = app
            .clone()
            .oneshot(request_with_token(
                "GET",
                "/v1/ops/storage",
                &member_tok,
                None,
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::FORBIDDEN);

        // Admin gets storage health metrics.
        let resp = app
            .clone()
            .oneshot(request_with_token(
                "GET",
                "/v1/ops/storage",
                &admin_tok,
                None,
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let json = read_json(resp).await;
        assert!(json["page_count"].as_i64().unwrap() > 0);
        assert!(json["page_size"].as_i64().unwrap() > 0);
        assert!(json["size_bytes"].as_i64().unwrap() > 0);
        assert!(json["journal_mode"].as_str().is_some());
        assert!(json.get("wal_frames").is_some());

        // backup-now is also admin-gated.
        let resp = app
            .clone()
            .oneshot(request_with_token(
                "POST",
                "/v1/ops/backup-now",
                &member_tok,
                None,
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::FORBIDDEN);
    }
}
