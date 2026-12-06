//! Python workspace status/install and per-user Custom Tools Studio API routes (v0.75.0).

use super::*;
use crate::custom_tools::{
    CustomTools, MAX_CUSTOM_TOOLS_PER_USER, validate_and_build_upsert, validate_custom_slug,
};
use crate::store::CustomToolUpsert;

fn default_true() -> bool {
    true
}

fn default_empty_object() -> Value {
    json!({})
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct InstallPythonPackagesRequest {
    #[serde(default)]
    packages: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct PutCustomToolRequest {
    name: String,
    #[serde(default)]
    description: String,
    kind: String,
    #[serde(default = "default_empty_object")]
    config: Value,
    #[serde(default = "default_empty_object")]
    parameters_schema: Value,
    #[serde(default)]
    read_only: bool,
    #[serde(default = "default_true")]
    enabled: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct TestCustomToolRequest {
    #[serde(default = "default_empty_object")]
    args: Value,
}

pub fn routes() -> Router<Arc<ApiState>> {
    Router::new()
        .route("/v1/python/status", get(python_status))
        .route("/v1/python/install", post(python_install))
        .route("/v1/custom-tools", get(list_custom_tools))
        .route(
            "/v1/custom-tools/{slug}",
            get(get_custom_tool)
                .put(put_custom_tool)
                .delete(delete_custom_tool),
        )
        .route("/v1/custom-tools/{slug}/test", post(test_custom_tool))
}

/// `GET /v1/python/status`: managed Python workspace readiness and package list.
pub(super) async fn python_status(
    State(state): State<Arc<ApiState>>,
    Extension(_user): Extension<ActingUser>,
) -> Result<Json<Value>> {
    Ok(Json(serde_json::to_value(state.python_workspace.status())?))
}

/// `POST /v1/python/install`: ensure the managed Python venv exists and install
/// optional validated PyPI binary wheel packages.
pub(super) async fn python_install(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
    Json(body): Json<InstallPythonPackagesRequest>,
) -> Result<Json<Value>> {
    let installed = if body.packages.is_empty() {
        let _ = state.python_workspace.ensure_ready().await?;
        Vec::new()
    } else {
        state
            .python_workspace
            .ensure_packages(&body.packages)
            .await?
    };
    state.store.record_audit(
        &user.id,
        "python.packages.installed",
        None,
        None,
        None,
        None,
        Some(state.runtime.policy_version()),
        Some(&json!({"installed": installed})),
    )?;
    Ok(Json(json!({
        "installed": installed,
        "status": state.python_workspace.status(),
    })))
}

/// `GET /v1/custom-tools`: list the caller's saved `custom.<slug>` tools.
pub(super) async fn list_custom_tools(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
) -> Result<Json<Value>> {
    let tools = state.store.list_custom_tools(&user.id)?;
    Ok(Json(json!({ "tools": tools })))
}

/// `GET /v1/custom-tools/{slug}`: fetch one caller-owned custom tool definition.
pub(super) async fn get_custom_tool(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
    Path(slug): Path<String>,
) -> Result<Json<Value>> {
    validate_custom_slug(&slug)?;
    let tool = state
        .store
        .get_custom_tool(&user.id, &slug)?
        .ok_or_else(|| SeraError::NotFound(format!("custom tool {slug}")))?;
    Ok(Json(json!({ "tool": tool })))
}

/// `PUT /v1/custom-tools/{slug}`: create or update a caller-owned custom tool.
pub(super) async fn put_custom_tool(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
    Path(slug): Path<String>,
    Json(body): Json<PutCustomToolRequest>,
) -> Result<Json<Value>> {
    validate_custom_slug(&slug)?;
    let exists = state.store.get_custom_tool(&user.id, &slug)?.is_some();
    if !exists && state.store.count_custom_tools(&user.id)? >= MAX_CUSTOM_TOOLS_PER_USER {
        return Err(SeraError::Validation(format!(
            "at most {MAX_CUSTOM_TOOLS_PER_USER} custom tools allowed per user"
        )));
    }
    let raw = CustomToolUpsert {
        slug: slug.clone(),
        name: body.name,
        description: body.description,
        kind: body.kind,
        config: body.config,
        parameters_schema: body.parameters_schema,
        read_only: body.read_only,
        enabled: body.enabled,
    };
    let validated = validate_and_build_upsert(raw, state.runtime.policy())?;
    state.runtime.scan_owner_output(&user.id, &validated.name)?;
    state
        .runtime
        .scan_owner_output(&user.id, &validated.description)?;

    let tool = state.store.upsert_custom_tool(&user.id, &validated)?;
    state.store.record_audit(
        &user.id,
        "custom_tool.saved",
        Some(&format!(
            "{}{}",
            crate::custom_tools::CUSTOM_TOOL_PREFIX,
            slug
        )),
        None,
        None,
        None,
        Some(state.runtime.policy_version()),
        Some(&json!({
            "slug": tool.slug,
            "kind": tool.kind,
            "read_only": tool.read_only,
            "enabled": tool.enabled,
        })),
    )?;
    Ok(Json(json!({ "tool": tool })))
}

/// `DELETE /v1/custom-tools/{slug}`: remove one caller-owned custom tool.
pub(super) async fn delete_custom_tool(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
    Path(slug): Path<String>,
) -> Result<Json<Value>> {
    validate_custom_slug(&slug)?;
    if !state.store.delete_custom_tool(&user.id, &slug)? {
        return Err(SeraError::NotFound(format!("custom tool {slug}")));
    }
    state.store.record_audit(
        &user.id,
        "custom_tool.deleted",
        Some(&format!(
            "{}{}",
            crate::custom_tools::CUSTOM_TOOL_PREFIX,
            slug
        )),
        None,
        None,
        None,
        Some(state.runtime.policy_version()),
        Some(&json!({ "slug": slug })),
    )?;
    Ok(Json(json!({ "deleted": slug })))
}

/// `POST /v1/custom-tools/{slug}/test`: run a custom tool with owner test arguments.
pub(super) async fn test_custom_tool(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
    Path(slug): Path<String>,
    Json(body): Json<TestCustomToolRequest>,
) -> Result<Json<Value>> {
    let output = CustomTools::test_tool(&state.custom_tools, &user.id, &slug, body.args).await?;
    Ok(Json(json!({
        "content": output.content,
        "data": output.data,
        "artifact_hash": output.artifact_hash,
        "filename": output.filename,
    })))
}

#[cfg(test)]
mod tests {
    use crate::api::tests::{app, member_with_session, read_json, request_with_token};
    use axum::http::StatusCode;
    use serde_json::json;
    use tower::ServiceExt;

    const ADMIN_TOKEN: &str = "test-token-that-is-long-enough-123";

    #[tokio::test]
    async fn python_status_and_install_validate_packages() {
        let (app, _config, _store) = app();

        let status_resp = app
            .clone()
            .oneshot(request_with_token(
                "GET",
                "/v1/python/status",
                ADMIN_TOKEN,
                None,
            ))
            .await
            .unwrap();
        assert_eq!(status_resp.status(), StatusCode::OK);
        let status = read_json(status_resp).await;
        assert_eq!(status["enabled"], true);
        assert!(status["default_packages"].as_array().is_some());

        // Invalid package spec (shell metacharacter) is rejected before spawning pip.
        let bad = app
            .oneshot(request_with_token(
                "POST",
                "/v1/python/install",
                ADMIN_TOKEN,
                Some(json!({"packages": ["reportlab;rm -rf /"]})),
            ))
            .await
            .unwrap();
        assert_eq!(bad.status(), StatusCode::UNPROCESSABLE_ENTITY);
    }

    #[tokio::test]
    async fn custom_tools_api_is_uid_scoped_and_validates_definitions() {
        let (app, _config, store) = app();
        let (_member_user, member) = member_with_session(&store);

        // Invalid kind is rejected.
        let bad = app
            .clone()
            .oneshot(request_with_token(
                "PUT",
                "/v1/custom-tools/bad_tool",
                ADMIN_TOKEN,
                Some(json!({
                    "name": "Bad Tool",
                    "kind": "shell",
                    "config": {}
                })),
            ))
            .await
            .unwrap();
        assert_eq!(bad.status(), StatusCode::UNPROCESSABLE_ENTITY);

        // Save valid custom HTTP webhook tool as admin.
        let saved = app
            .clone()
            .oneshot(request_with_token(
                "PUT",
                "/v1/custom-tools/weather_ping",
                ADMIN_TOKEN,
                Some(json!({
                    "name": "Weather Ping",
                    "description": "Reads forecast",
                    "kind": "http",
                    "read_only": true,
                    "enabled": true,
                    "parameters_schema": {
                        "type": "object",
                        "properties": {"city": {"type": "string"}}
                    },
                    "config": {
                        "method": "GET",
                        "url_template": "https://api.example.invalid/weather?q={{city}}"
                    }
                })),
            ))
            .await
            .unwrap();
        assert_eq!(saved.status(), StatusCode::OK);
        let saved_json = read_json(saved).await;
        assert_eq!(saved_json["tool"]["slug"], "weather_ping");
        assert_eq!(saved_json["tool"]["kind"], "http");

        // Admin sees it; member does NOT.
        let admin_list = read_json(
            app.clone()
                .oneshot(request_with_token(
                    "GET",
                    "/v1/custom-tools",
                    ADMIN_TOKEN,
                    None,
                ))
                .await
                .unwrap(),
        )
        .await;
        assert_eq!(admin_list["tools"].as_array().unwrap().len(), 1);

        let member_list = read_json(
            app.clone()
                .oneshot(request_with_token("GET", "/v1/custom-tools", &member, None))
                .await
                .unwrap(),
        )
        .await;
        assert!(member_list["tools"].as_array().unwrap().is_empty());

        let member_get = app
            .clone()
            .oneshot(request_with_token(
                "GET",
                "/v1/custom-tools/weather_ping",
                &member,
                None,
            ))
            .await
            .unwrap();
        assert_eq!(member_get.status(), StatusCode::NOT_FOUND);

        let member_del = app
            .clone()
            .oneshot(request_with_token(
                "DELETE",
                "/v1/custom-tools/weather_ping",
                &member,
                None,
            ))
            .await
            .unwrap();
        assert_eq!(member_del.status(), StatusCode::NOT_FOUND);

        // Admin can get & delete.
        let admin_get = app
            .clone()
            .oneshot(request_with_token(
                "GET",
                "/v1/custom-tools/weather_ping",
                ADMIN_TOKEN,
                None,
            ))
            .await
            .unwrap();
        assert_eq!(admin_get.status(), StatusCode::OK);

        let del = app
            .oneshot(request_with_token(
                "DELETE",
                "/v1/custom-tools/weather_ping",
                ADMIN_TOKEN,
                None,
            ))
            .await
            .unwrap();
        assert_eq!(del.status(), StatusCode::OK);
    }
}
