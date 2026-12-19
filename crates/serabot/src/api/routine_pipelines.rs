//! Bounded Routine Pipelines HTTP endpoints (0.75.4).
//!
//! UID-scoped CRUD for routine pipelines, run triggering (respecting the
//! automation freeze), run history, artifact lineage, and artifact diff.

use super::*;
use crate::routine_pipelines::{
    ArtifactDiff, PipelineInput, diff_texts, execute_pipeline, get_artifact_lineage,
};

pub fn routes() -> Router<Arc<ApiState>> {
    Router::new()
        .route("/v1/pipelines", get(list_pipelines).post(create_pipeline))
        .route(
            "/v1/pipelines/{id}",
            put(update_pipeline).delete(delete_pipeline),
        )
        .route("/v1/pipelines/{id}/run", post(run_pipeline))
        .route("/v1/pipelines/{id}/runs", get(list_pipeline_runs))
        .route("/v1/artifacts/{hash}/diff", get(artifact_diff))
        .route("/v1/artifacts/{hash}/lineage", get(artifact_lineage))
}

/// `GET /v1/pipelines`: list the acting user's routine pipelines.
pub(super) async fn list_pipelines(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
) -> Result<Json<Value>> {
    let pipelines = state.store.list_pipelines(&user.id)?;
    Ok(Json(json!({ "pipelines": pipelines })))
}

/// `POST /v1/pipelines`: create one UID-scoped routine pipeline.
pub(super) async fn create_pipeline(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
    Json(body): Json<PipelineInput>,
) -> Result<(StatusCode, Json<Value>)> {
    let pipeline = state.store.create_pipeline(&user.id, &body)?;
    state.store.record_audit(
        &user.id,
        "pipeline.created",
        None,
        None,
        None,
        None,
        Some(state.runtime.policy_version()),
        Some(&json!({
            "id": pipeline.id,
            "name": pipeline.name,
            "steps": pipeline.steps.len(),
        })),
    )?;
    Ok((StatusCode::CREATED, Json(json!({ "pipeline": pipeline }))))
}

/// `PUT /v1/pipelines/{id}`: update one UID-scoped routine pipeline.
pub(super) async fn update_pipeline(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
    Path(id): Path<String>,
    Json(body): Json<PipelineInput>,
) -> Result<Json<Value>> {
    crate::util::validate_id(&id)?;
    let pipeline = state.store.update_pipeline(&user.id, &id, &body)?;
    state.store.record_audit(
        &user.id,
        "pipeline.updated",
        None,
        None,
        None,
        None,
        Some(state.runtime.policy_version()),
        Some(&json!({
            "id": pipeline.id,
            "name": pipeline.name,
            "enabled": pipeline.enabled,
        })),
    )?;
    Ok(Json(json!({ "pipeline": pipeline })))
}

/// `DELETE /v1/pipelines/{id}`: delete one UID-scoped routine pipeline.
pub(super) async fn delete_pipeline(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
    Path(id): Path<String>,
) -> Result<Json<Value>> {
    crate::util::validate_id(&id)?;
    let deleted = state.store.delete_pipeline(&user.id, &id)?;
    if !deleted {
        return Err(SeraError::NotFound(format!("pipeline {id}")));
    }
    state.store.record_audit(
        &user.id,
        "pipeline.deleted",
        None,
        None,
        None,
        None,
        Some(state.runtime.policy_version()),
        Some(&json!({ "id": id })),
    )?;
    Ok(Json(json!({ "deleted": true })))
}

/// `POST /v1/pipelines/{id}/run`: trigger a pipeline run. Respects the
/// emergency automation freeze and the 3-strike circuit breaker. Accepts an
/// optional `{"from_step": N}` body to re-run from a failed step.
pub(super) async fn run_pipeline(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
    Path(id): Path<String>,
    body: axum::body::Bytes,
) -> Result<Json<Value>> {
    crate::util::validate_id(&id)?;

    #[derive(Debug, Default, Deserialize)]
    #[serde(deny_unknown_fields)]
    struct RunRequest {
        #[serde(default)]
        from_step: Option<usize>,
    }

    let req: RunRequest = if body.is_empty() {
        RunRequest::default()
    } else {
        serde_json::from_slice(&body)
            .map_err(|error| SeraError::Validation(format!("invalid JSON body: {error}")))?
    };

    let fetcher = crate::job_watch::job_fetcher(&state.config).ok();
    let outcome = execute_pipeline(
        &state.store,
        &user.id,
        &id,
        req.from_step.unwrap_or(0),
        fetcher.as_ref(),
        state.runtime.policy(),
    )
    .await?;

    Ok(Json(json!({
        "run": outcome.run,
        "steps": outcome.steps,
    })))
}

/// `GET /v1/pipelines/{id}/runs`: list run history for one pipeline.
pub(super) async fn list_pipeline_runs(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
    Path(id): Path<String>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Json<Value>> {
    crate::util::validate_id(&id)?;
    // Confirm the pipeline belongs to the caller (404 on foreign ids).
    state
        .store
        .get_pipeline(&user.id, &id)?
        .ok_or_else(|| SeraError::NotFound(format!("pipeline {id}")))?;
    let limit = query
        .get("limit")
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(20)
        .clamp(1, 100);
    let runs = state.store.list_runs(&user.id, &id, limit)?;
    Ok(Json(json!({ "runs": runs })))
}

/// `GET /v1/artifacts/{hash}/lineage`: artifact lineage (parent hash + run id).
pub(super) async fn artifact_lineage(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
    Path(hash): Path<String>,
) -> Result<Json<Value>> {
    validate_hash(&hash)?;
    if !state.store.user_owns_artifact(&user.id, &hash)? {
        return Err(SeraError::NotFound(format!("artifact {hash}")));
    }
    let lineage = get_artifact_lineage(&state.store, &user.id, &hash)?
        .ok_or_else(|| SeraError::NotFound(format!("artifact {hash}")))?;
    Ok(Json(json!({ "lineage": lineage })))
}

/// `GET /v1/artifacts/{hash}/diff?against={other_hash}`: line-based diff
/// between two of the acting user's text/markdown/JSON artifacts.
pub(super) async fn artifact_diff(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
    Path(hash): Path<String>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Json<Value>> {
    validate_hash(&hash)?;
    let against = query
        .get("against")
        .ok_or_else(|| SeraError::Validation("missing `against` query parameter".into()))?;
    validate_hash(against)?;

    let from_text = read_artifact_text(&state, &user.id, against)?;
    let to_text = read_artifact_text(&state, &user.id, &hash)?;

    let diff: ArtifactDiff = diff_texts(against, &from_text, &hash, &to_text);
    Ok(Json(json!({
        "diff": diff,
        "lineage": get_artifact_lineage(&state.store, &user.id, &hash)?,
    })))
}

fn validate_hash(hash: &str) -> Result<()> {
    let valid = hash.len() == 64 && hash.chars().all(|c| c.is_ascii_hexdigit());
    if !valid {
        return Err(SeraError::Validation(
            "hash must be a 64-character sha256 hex string".into(),
        ));
    }
    Ok(())
}

/// Read the text content of one UID-scoped artifact for diffing.
fn read_artifact_text(state: &Arc<ApiState>, user_id: &str, hash: &str) -> Result<String> {
    if !state.store.user_owns_artifact(user_id, hash)? {
        return Err(SeraError::NotFound(format!("artifact {hash}")));
    }
    let artifact = state.artifacts.load(hash)?;
    let text = String::from_utf8_lossy(&artifact.bytes).to_string();
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::tests::{app, mint_for, read_json, request_with_token};
    use tower::ServiceExt;

    fn sample_pipeline_body(name: &str) -> Value {
        json!({
            "name": name,
            "description": "Test pipeline",
            "steps": [
                {"kind": "rag_search", "query": "roadmap", "top_k": 3},
                {"kind": "sql_read", "target": "memories", "limit": 5},
                {"kind": "deliver_brief", "sources": ["step_0", "step_1"], "title": "Brief"}
            ],
            "enabled": true
        })
    }

    #[tokio::test]
    async fn pipeline_crud_uid_isolation() {
        let (app, _config, store) = app();
        let alice = store
            .create_user("sub-pipe-a", "pipe-a@example.example", "Alice")
            .unwrap();
        let bob = store
            .create_user("sub-pipe-b", "pipe-b@example.example", "Bob")
            .unwrap();
        let alice_tok = mint_for(&store, &alice.id, "pipe-a");
        let bob_tok = mint_for(&store, &bob.id, "pipe-b");

        // Alice creates a pipeline.
        let created = app
            .clone()
            .oneshot(request_with_token(
                "POST",
                "/v1/pipelines",
                &alice_tok,
                Some(sample_pipeline_body("Daily Brief")),
            ))
            .await
            .unwrap();
        assert_eq!(created.status(), StatusCode::CREATED);
        let body = read_json(created).await;
        let pipeline_id = body["pipeline"]["id"].as_str().unwrap().to_owned();
        assert_eq!(body["pipeline"]["name"], "Daily Brief");
        assert_eq!(body["pipeline"]["steps"].as_array().unwrap().len(), 3);

        // Bob sees an empty list and cannot access Alice's pipeline.
        let bob_list = app
            .clone()
            .oneshot(request_with_token("GET", "/v1/pipelines", &bob_tok, None))
            .await
            .unwrap();
        assert!(
            read_json(bob_list).await["pipelines"]
                .as_array()
                .unwrap()
                .is_empty()
        );

        let bob_get = app
            .clone()
            .oneshot(request_with_token(
                "GET",
                &format!("/v1/pipelines/{pipeline_id}/runs"),
                &bob_tok,
                None,
            ))
            .await
            .unwrap();
        assert_eq!(bob_get.status(), StatusCode::NOT_FOUND);

        let bob_del = app
            .clone()
            .oneshot(request_with_token(
                "DELETE",
                &format!("/v1/pipelines/{pipeline_id}"),
                &bob_tok,
                None,
            ))
            .await
            .unwrap();
        assert_eq!(bob_del.status(), StatusCode::NOT_FOUND);

        // Alice updates and lists.
        let updated = app
            .clone()
            .oneshot(request_with_token(
                "PUT",
                &format!("/v1/pipelines/{pipeline_id}"),
                &alice_tok,
                Some(sample_pipeline_body("Daily Brief v2")),
            ))
            .await
            .unwrap();
        assert_eq!(updated.status(), StatusCode::OK);
        assert_eq!(
            read_json(updated).await["pipeline"]["name"],
            "Daily Brief v2"
        );

        let alice_list = app
            .clone()
            .oneshot(request_with_token("GET", "/v1/pipelines", &alice_tok, None))
            .await
            .unwrap();
        assert_eq!(
            read_json(alice_list).await["pipelines"]
                .as_array()
                .unwrap()
                .len(),
            1
        );

        // Alice deletes.
        let del = app
            .clone()
            .oneshot(request_with_token(
                "DELETE",
                &format!("/v1/pipelines/{pipeline_id}"),
                &alice_tok,
                None,
            ))
            .await
            .unwrap();
        assert_eq!(del.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn pipeline_validation_rejects_bad_input() {
        let (app, _config, store) = app();
        let alice = store
            .create_user("sub-pipe-val", "pipe-val@example.example", "Alice")
            .unwrap();
        let alice_tok = mint_for(&store, &alice.id, "pipe-val");

        // Empty steps.
        let bad = app
            .clone()
            .oneshot(request_with_token(
                "POST",
                "/v1/pipelines",
                &alice_tok,
                Some(json!({"name": "x", "steps": []})),
            ))
            .await
            .unwrap();
        assert_eq!(bad.status(), StatusCode::UNPROCESSABLE_ENTITY);

        // Too many steps.
        let too_many = app
            .clone()
            .oneshot(request_with_token(
                "POST",
                "/v1/pipelines",
                &alice_tok,
                Some(json!({
                    "name": "x",
                    "steps": (0..9).map(|_| json!({"kind": "rag_search", "query": "q"})).collect::<Vec<_>>()
                })),
            ))
            .await
            .unwrap();
        assert_eq!(too_many.status(), StatusCode::UNPROCESSABLE_ENTITY);

        // Bad sql_read target.
        let bad_target = app
            .clone()
            .oneshot(request_with_token(
                "POST",
                "/v1/pipelines",
                &alice_tok,
                Some(json!({
                    "name": "x",
                    "steps": [{"kind": "sql_read", "target": "users; DROP TABLE users"}]
                })),
            ))
            .await
            .unwrap();
        assert_eq!(bad_target.status(), StatusCode::UNPROCESSABLE_ENTITY);
    }

    #[tokio::test]
    async fn pipeline_run_executes_steps_in_order_and_records_history() {
        let (app, _config, store) = app();
        let alice = store
            .create_user("sub-pipe-run", "pipe-run@example.example", "Alice")
            .unwrap();
        let alice_tok = mint_for(&store, &alice.id, "pipe-run");

        // Seed some memories for rag_search/sql_read to find.
        crate::memory::add(
            &store,
            &alice.id,
            "fact",
            "The roadmap ships in June",
            "test",
        )
        .unwrap();

        let created = app
            .clone()
            .oneshot(request_with_token(
                "POST",
                "/v1/pipelines",
                &alice_tok,
                Some(sample_pipeline_body("Run Test")),
            ))
            .await
            .unwrap();
        let pipeline_id = read_json(created).await["pipeline"]["id"]
            .as_str()
            .unwrap()
            .to_owned();

        // Trigger a run.
        let run = app
            .clone()
            .oneshot(request_with_token(
                "POST",
                &format!("/v1/pipelines/{pipeline_id}/run"),
                &alice_tok,
                None,
            ))
            .await
            .unwrap();
        assert_eq!(run.status(), StatusCode::OK);
        let run_body = read_json(run).await;
        assert_eq!(run_body["run"]["status"], "completed");
        let steps = run_body["steps"].as_array().unwrap();
        assert_eq!(steps.len(), 3);
        assert_eq!(steps[0]["kind"], "rag_search");
        assert_eq!(steps[0]["status"], "ok");
        assert_eq!(steps[1]["kind"], "sql_read");
        assert_eq!(steps[1]["status"], "ok");
        assert_eq!(steps[2]["kind"], "deliver_brief");
        assert_eq!(steps[2]["status"], "ok");

        // Run history is recorded.
        let history = app
            .clone()
            .oneshot(request_with_token(
                "GET",
                &format!("/v1/pipelines/{pipeline_id}/runs"),
                &alice_tok,
                None,
            ))
            .await
            .unwrap();
        assert_eq!(history.status(), StatusCode::OK);
        let runs = read_json(history).await["runs"].as_array().unwrap().clone();
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0]["status"], "completed");
    }

    #[tokio::test]
    async fn pipeline_freeze_blocks_runs() {
        let (app, _config, store) = app();
        let alice = store
            .create_user("sub-pipe-freeze", "pipe-freeze@example.example", "Alice")
            .unwrap();
        let alice_tok = mint_for(&store, &alice.id, "pipe-freeze");

        let created = app
            .clone()
            .oneshot(request_with_token(
                "POST",
                "/v1/pipelines",
                &alice_tok,
                Some(sample_pipeline_body("Frozen")),
            ))
            .await
            .unwrap();
        let pipeline_id = read_json(created).await["pipeline"]["id"]
            .as_str()
            .unwrap()
            .to_owned();

        // Freeze automation.
        store
            .freeze_automation(&alice.id, "Emergency stop")
            .unwrap();

        // Run is blocked.
        let run = app
            .clone()
            .oneshot(request_with_token(
                "POST",
                &format!("/v1/pipelines/{pipeline_id}/run"),
                &alice_tok,
                None,
            ))
            .await
            .unwrap();
        assert_eq!(run.status(), StatusCode::UNPROCESSABLE_ENTITY);

        // Thaw and run succeeds.
        store.thaw_automation(&alice.id).unwrap();
        let run2 = app
            .clone()
            .oneshot(request_with_token(
                "POST",
                &format!("/v1/pipelines/{pipeline_id}/run"),
                &alice_tok,
                None,
            ))
            .await
            .unwrap();
        assert_eq!(run2.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn pipeline_step_failure_stops_downstream() {
        let (app, _config, store) = app();
        let alice = store
            .create_user("sub-pipe-fail", "pipe-fail@example.example", "Alice")
            .unwrap();
        let alice_tok = mint_for(&store, &alice.id, "pipe-fail");

        // Pipeline where step 1 (extract) references a non-existent cursor key,
        // so it fails and step 2 (deliver_brief) must not run.
        let created = app
            .clone()
            .oneshot(request_with_token(
                "POST",
                "/v1/pipelines",
                &alice_tok,
                Some(json!({
                    "name": "Fail Test",
                    "steps": [
                        {"kind": "rag_search", "query": "nothing matches this"},
                        {"kind": "extract", "from": "step_99", "pattern": "/value"},
                        {"kind": "deliver_brief", "sources": ["step_0"]}
                    ]
                })),
            ))
            .await
            .unwrap();
        assert_eq!(created.status(), StatusCode::CREATED);
        let pipeline_id = read_json(created).await["pipeline"]["id"]
            .as_str()
            .unwrap()
            .to_owned();

        let run = app
            .clone()
            .oneshot(request_with_token(
                "POST",
                &format!("/v1/pipelines/{pipeline_id}/run"),
                &alice_tok,
                None,
            ))
            .await
            .unwrap();
        assert_eq!(run.status(), StatusCode::OK);
        let run_body = read_json(run).await;
        assert_eq!(run_body["run"]["status"], "failed");
        let steps = run_body["steps"].as_array().unwrap();
        // Only 2 steps ran: rag_search (ok) + extract (failed). deliver_brief never ran.
        assert_eq!(steps.len(), 2);
        assert_eq!(steps[0]["status"], "ok");
        assert_eq!(steps[1]["status"], "failed");
        assert!(run_body["run"]["error"].as_str().is_some());
    }
}
