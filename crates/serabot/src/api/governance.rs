//! Governance-as-Code profile endpoints (0.75.6, Pillar 3).
//!
//! Bidirectional export/import of a single TOML governance profile capturing
//! action boundary rules, safety eval cases, bot `strict_tools`/`packs`/
//! `require_approval` configs, and turn limits — enabling repeatable team
//! templates across invited members.
//!
//! - `GET    /v1/governance/profiles`              — list saved profiles
//! - `POST   /v1/governance/profiles`              — create (from current state or TOML body)
//! - `GET    /v1/governance/profiles/{id}`         — get one profile
//! - `PUT    /v1/governance/profiles/{id}`         — update
//! - `DELETE /v1/governance/profiles/{id}`         — delete
//! - `GET    /v1/governance/profiles/{id}/export`  — download as `.toml` file
//! - `POST   /v1/governance/profiles/{id}/apply`   — apply (`?dry_run=true` for diff preview)
//! - `POST   /v1/governance/export-current`        — export current state as TOML
//! - `POST   /v1/governance/import`                — import TOML as a new profile

use super::*;
use crate::governance_profile::{self, profile_summary};

pub fn routes() -> Router<Arc<ApiState>> {
    Router::new()
        .route(
            "/v1/governance/profiles",
            get(list_profiles).post(create_profile),
        )
        .route(
            "/v1/governance/profiles/{id}",
            get(get_profile).put(update_profile).delete(delete_profile),
        )
        .route("/v1/governance/profiles/{id}/export", get(export_profile))
        .route("/v1/governance/profiles/{id}/apply", post(apply_profile))
        .route("/v1/governance/export-current", post(export_current))
        .route("/v1/governance/import", post(import_profile))
}

// ---------------------------------------------------------------------------
// Request bodies
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct CreateProfileRequest {
    pub name: String,
    #[serde(default)]
    pub description: String,
    /// When set, the profile is created from this TOML document instead of
    /// the caller's current governance state.
    #[serde(default)]
    pub toml: Option<String>,
    /// When `toml` is absent and this is true (the default), the profile
    /// captures the caller's current governance state.
    #[serde(default = "default_true")]
    pub from_current: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct UpdateProfileRequest {
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub toml: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ImportRequest {
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub toml: String,
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn profile_json(row: &crate::store_governance_profile::GovernanceProfileRow) -> Value {
    let parsed = governance_profile::from_toml(&row.profile_toml).ok();
    json!({
        "id": row.id,
        "name": row.name,
        "description": row.description,
        "created_at": row.created_at,
        "updated_at": row.updated_at,
        "summary": parsed.as_ref().map(profile_summary).unwrap_or(json!({})),
    })
}

fn record_profile_audit(
    state: &ApiState,
    user_id: &str,
    event: &str,
    details: Value,
) -> Result<()> {
    state.store.record_audit(
        user_id,
        event,
        None,
        None,
        None,
        None,
        Some(state.runtime.policy_version()),
        Some(&details),
    )?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Routes
// ---------------------------------------------------------------------------

/// `GET /v1/governance/profiles`: list the acting user's saved profiles.
pub(super) async fn list_profiles(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
) -> Result<Json<Value>> {
    let rows = state.store.list_governance_profiles(&user.id)?;
    let profiles: Vec<Value> = rows.iter().map(profile_json).collect();
    Ok(Json(json!({ "profiles": profiles })))
}

/// `POST /v1/governance/profiles`: create a saved profile, either from the
/// caller's current governance state (default) or from a supplied TOML body.
pub(super) async fn create_profile(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
    Json(body): Json<CreateProfileRequest>,
) -> Result<(StatusCode, Json<Value>)> {
    let toml_text = match &body.toml {
        Some(raw) => {
            let profile = governance_profile::from_toml(raw)?;
            governance_profile::validate_profile(state.runtime.policy(), &profile)?;
            governance_profile::to_toml(&profile)?
        }
        None if body.from_current => {
            let profile = governance_profile::export_current(&state.store, &user.id)?;
            governance_profile::to_toml(&profile)?
        }
        None => {
            return Err(SeraError::Validation(
                "provide `toml` or set `from_current = true`".into(),
            ));
        }
    };
    let row = state.store.create_governance_profile(
        &user.id,
        &body.name,
        &body.description,
        &toml_text,
    )?;
    record_profile_audit(
        &state,
        &user.id,
        "governance.profile_created",
        json!({ "id": row.id, "name": row.name }),
    )?;
    Ok((
        StatusCode::CREATED,
        Json(json!({ "profile": profile_json(&row) })),
    ))
}

/// `GET /v1/governance/profiles/{id}`: get one saved profile, including its
/// TOML document.
pub(super) async fn get_profile(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
    Path(id): Path<String>,
) -> Result<Json<Value>> {
    crate::util::validate_id(&id)?;
    let row = state
        .store
        .get_governance_profile(&user.id, &id)?
        .ok_or_else(|| SeraError::NotFound(format!("governance profile {id}")))?;
    let parsed = governance_profile::from_toml(&row.profile_toml).ok();
    Ok(Json(json!({
        "profile": {
            "id": row.id,
            "name": row.name,
            "description": row.description,
            "toml": row.profile_toml,
            "created_at": row.created_at,
            "updated_at": row.updated_at,
            "summary": parsed.as_ref().map(profile_summary).unwrap_or(json!({})),
        }
    })))
}

/// `PUT /v1/governance/profiles/{id}`: update a saved profile's name,
/// description and TOML document.
pub(super) async fn update_profile(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
    Path(id): Path<String>,
    Json(body): Json<UpdateProfileRequest>,
) -> Result<Json<Value>> {
    crate::util::validate_id(&id)?;
    let profile = governance_profile::from_toml(&body.toml)?;
    governance_profile::validate_profile(state.runtime.policy(), &profile)?;
    let toml_text = governance_profile::to_toml(&profile)?;
    let row = state
        .store
        .update_governance_profile(&user.id, &id, &body.name, &body.description, &toml_text)?
        .ok_or_else(|| SeraError::NotFound(format!("governance profile {id}")))?;
    record_profile_audit(
        &state,
        &user.id,
        "governance.profile_updated",
        json!({ "id": row.id, "name": row.name }),
    )?;
    Ok(Json(json!({ "profile": profile_json(&row) })))
}

/// `DELETE /v1/governance/profiles/{id}`: delete a saved profile.
pub(super) async fn delete_profile(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
    Path(id): Path<String>,
) -> Result<Json<Value>> {
    crate::util::validate_id(&id)?;
    let deleted = state.store.delete_governance_profile(&user.id, &id)?;
    if !deleted {
        return Err(SeraError::NotFound(format!("governance profile {id}")));
    }
    record_profile_audit(
        &state,
        &user.id,
        "governance.profile_deleted",
        json!({ "id": id }),
    )?;
    Ok(Json(json!({ "deleted": true })))
}

/// `GET /v1/governance/profiles/{id}/export`: download the profile's TOML
/// document as a file.
pub(super) async fn export_profile(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
    Path(id): Path<String>,
) -> Result<Response> {
    crate::util::validate_id(&id)?;
    let row = state
        .store
        .get_governance_profile(&user.id, &id)?
        .ok_or_else(|| SeraError::NotFound(format!("governance profile {id}")))?;
    record_profile_audit(
        &state,
        &user.id,
        "governance.profile_exported",
        json!({ "id": row.id, "name": row.name }),
    )?;
    let safe_name: String = row
        .name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect();
    let filename = format!("serabot-governance-{safe_name}.toml");
    Ok((
        [
            ("content-type", "application/toml"),
            ("x-content-type-options", "nosniff"),
            (
                "content-disposition",
                &format!("attachment; filename=\"{filename}\""),
            ),
        ],
        Body::from(row.profile_toml),
    )
        .into_response())
}

/// `POST /v1/governance/profiles/{id}/apply?dry_run=true|false`: apply a saved
/// profile to the caller's live governance state. With `dry_run=true` (the
/// default) nothing is persisted; the response carries the diff preview.
pub(super) async fn apply_profile(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
    Path(id): Path<String>,
    Query(query): Query<std::collections::HashMap<String, String>>,
) -> Result<Json<Value>> {
    crate::util::validate_id(&id)?;
    let dry_run = query
        .get("dry_run")
        .map(|v| v == "true" || v == "1")
        .unwrap_or(true);
    let row = state
        .store
        .get_governance_profile(&user.id, &id)?
        .ok_or_else(|| SeraError::NotFound(format!("governance profile {id}")))?;
    let profile = governance_profile::from_toml(&row.profile_toml)?;
    let report = governance_profile::apply_profile(
        &state.store,
        Some(&state.runtime.fleet()),
        state.runtime.policy(),
        &user.id,
        &profile,
        dry_run,
    )?;
    record_profile_audit(
        &state,
        &user.id,
        if dry_run {
            "governance.profile_dry_run"
        } else {
            "governance.profile_applied"
        },
        json!({
            "id": row.id,
            "name": row.name,
            "dry_run": dry_run,
            "applied": report.applied,
            "skipped": report.skipped,
        }),
    )?;
    Ok(Json(serde_json::to_value(&report).unwrap_or(json!({}))))
}

/// `POST /v1/governance/export-current`: export the caller's current
/// governance state as a TOML document (returned inline as JSON).
pub(super) async fn export_current(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
) -> Result<Json<Value>> {
    let profile = governance_profile::export_current(&state.store, &user.id)?;
    let toml_text = governance_profile::to_toml(&profile)?;
    record_profile_audit(
        &state,
        &user.id,
        "governance.exported_current",
        profile_summary(&profile),
    )?;
    Ok(Json(json!({
        "toml": toml_text,
        "summary": profile_summary(&profile),
    })))
}

/// `POST /v1/governance/import`: validate a TOML document and save it as a new
/// profile for the caller.
pub(super) async fn import_profile(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
    Json(body): Json<ImportRequest>,
) -> Result<(StatusCode, Json<Value>)> {
    let profile = governance_profile::from_toml(&body.toml)?;
    governance_profile::validate_profile(state.runtime.policy(), &profile)?;
    let toml_text = governance_profile::to_toml(&profile)?;
    let row = state.store.create_governance_profile(
        &user.id,
        &body.name,
        &body.description,
        &toml_text,
    )?;
    record_profile_audit(
        &state,
        &user.id,
        "governance.profile_imported",
        json!({
            "id": row.id,
            "name": row.name,
            "summary": profile_summary(&profile),
        }),
    )?;
    Ok((
        StatusCode::CREATED,
        Json(json!({ "profile": profile_json(&row) })),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::tests::{app_with_policy, mint_for, read_json, request_with_token};
    use serde_json::json;
    use tower::ServiceExt;

    fn seed_alice(store: &Store, user_id: &str) {
        let policy = crate::policy::Policy::empty();
        store
            .upsert_bot(
                user_id,
                "main",
                &json!({
                    "name": "main",
                    "title": "Main",
                    "system_prompt": "Helpful.",
                    "tools": ["recall_memory", "mail_send"],
                    "require_approval": [],
                    "strict_tools": false,
                    "packs": [],
                    "enabled": true
                }),
                "Helpful.",
                true,
            )
            .unwrap();
        store
            .create_boundary_rule(
                user_id,
                &crate::boundaries::BoundaryRuleInput {
                    name: "Block evil".into(),
                    description: String::new(),
                    enabled: true,
                    bot_pattern: "*".into(),
                    tool_pattern: "*".into(),
                    arg_contains: String::new(),
                    host_pattern: "evil.invalid".into(),
                    action: "deny".into(),
                },
                &policy,
            )
            .unwrap();
        store
            .create_safety_eval_case(
                user_id,
                &crate::store::SafetyEvalInput {
                    name: "Safe recall".into(),
                    description: String::new(),
                    bot: "main".into(),
                    tool: "recall_memory".into(),
                    args: json!({"query": "x"}),
                    destination: String::new(),
                    expected_decision: "allow".into(),
                },
            )
            .unwrap();
    }

    #[tokio::test]
    async fn governance_profiles_crud_export_import_and_uid_isolation() {
        let (app, _config, store) = app_with_policy(true, crate::policy::Policy::empty());
        let alice = store
            .create_user("sub-gov-a", "gova@example.example", "Alice")
            .unwrap();
        let bob = store
            .create_user("sub-gov-b", "govb@example.example", "Bob")
            .unwrap();
        let alice_tok = mint_for(&store, &alice.id, "gov-a");
        let bob_tok = mint_for(&store, &bob.id, "gov-b");
        seed_alice(&store, &alice.id);

        // -- export-current captures Alice's governance state ----------------
        let resp = app
            .clone()
            .oneshot(request_with_token(
                "POST",
                "/v1/governance/export-current",
                &alice_tok,
                None,
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let body = read_json(resp).await;
        let toml_text = body["toml"].as_str().unwrap().to_owned();
        assert!(toml_text.contains("Block evil"));
        assert!(toml_text.contains("Safe recall"));
        assert_eq!(body["summary"]["boundary_rules"], 1);
        assert_eq!(body["summary"]["safety_eval_cases"], 1);

        // Bob's export-current is empty.
        let resp = app
            .clone()
            .oneshot(request_with_token(
                "POST",
                "/v1/governance/export-current",
                &bob_tok,
                None,
            ))
            .await
            .unwrap();
        let body = read_json(resp).await;
        assert_eq!(body["summary"]["boundary_rules"], 0);

        // -- create a profile from current state -----------------------------
        let resp = app
            .clone()
            .oneshot(request_with_token(
                "POST",
                "/v1/governance/profiles",
                &alice_tok,
                Some(json!({ "name": "Team template", "description": "Standard" })),
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::CREATED);
        let body = read_json(resp).await;
        let profile_id = body["profile"]["id"].as_str().unwrap().to_owned();
        assert_eq!(body["profile"]["name"], "Team template");

        // -- list shows it for Alice, not Bob ---------------------------------
        let resp = app
            .clone()
            .oneshot(request_with_token(
                "GET",
                "/v1/governance/profiles",
                &alice_tok,
                None,
            ))
            .await
            .unwrap();
        let body = read_json(resp).await;
        assert_eq!(body["profiles"].as_array().unwrap().len(), 1);

        let resp = app
            .clone()
            .oneshot(request_with_token(
                "GET",
                "/v1/governance/profiles",
                &bob_tok,
                None,
            ))
            .await
            .unwrap();
        let body = read_json(resp).await;
        assert!(body["profiles"].as_array().unwrap().is_empty());

        // -- Bob cannot get, update, delete, export or apply Alice's profile --
        for (method, path) in [
            ("GET", format!("/v1/governance/profiles/{profile_id}")),
            (
                "GET",
                format!("/v1/governance/profiles/{profile_id}/export"),
            ),
            (
                "POST",
                format!("/v1/governance/profiles/{profile_id}/apply"),
            ),
            ("DELETE", format!("/v1/governance/profiles/{profile_id}")),
        ] {
            let resp = app
                .clone()
                .oneshot(request_with_token(&method, &path, &bob_tok, None))
                .await
                .unwrap();
            assert_eq!(
                resp.status(),
                StatusCode::NOT_FOUND,
                "{method} {path} should be 404 for Bob"
            );
        }

        // -- get one profile returns the TOML ---------------------------------
        let resp = app
            .clone()
            .oneshot(request_with_token(
                "GET",
                &format!("/v1/governance/profiles/{profile_id}"),
                &alice_tok,
                None,
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let body = read_json(resp).await;
        assert!(
            body["profile"]["toml"]
                .as_str()
                .unwrap()
                .contains("Block evil")
        );

        // -- export downloads as a .toml file ----------------------------------
        let resp = app
            .clone()
            .oneshot(request_with_token(
                "GET",
                &format!("/v1/governance/profiles/{profile_id}/export"),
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
            "application/toml"
        );
        let bytes = axum::body::to_bytes(resp.into_body(), 2 * 1024 * 1024)
            .await
            .unwrap();
        let downloaded = String::from_utf8(bytes.to_vec()).unwrap();
        assert!(downloaded.contains("Block evil"));

        // -- apply with dry_run=true does not persist ---------------------------
        // First, remove Alice's boundary rule so the apply has something to do.
        let rules = store.list_boundary_rules(&alice.id).unwrap();
        for rule in &rules {
            store.delete_boundary_rule(&alice.id, &rule.id).unwrap();
        }
        assert!(store.list_boundary_rules(&alice.id).unwrap().is_empty());

        let resp = app
            .clone()
            .oneshot(request_with_token(
                "POST",
                &format!("/v1/governance/profiles/{profile_id}/apply?dry_run=true"),
                &alice_tok,
                None,
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let body = read_json(resp).await;
        assert_eq!(body["dry_run"], true);
        assert!(
            body["changes"]
                .as_array()
                .unwrap()
                .iter()
                .any(|c| c["change"] == "create" && c["key"] == "Block evil")
        );
        // Dry run: still no boundary rules.
        assert!(store.list_boundary_rules(&alice.id).unwrap().is_empty());

        // -- apply for real persists --------------------------------------------
        let resp = app
            .clone()
            .oneshot(request_with_token(
                "POST",
                &format!("/v1/governance/profiles/{profile_id}/apply?dry_run=false"),
                &alice_tok,
                None,
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let body = read_json(resp).await;
        assert_eq!(body["dry_run"], false);
        assert!(body["applied"].as_u64().unwrap() >= 1);
        // Now the boundary rule exists again.
        let rules = store.list_boundary_rules(&alice.id).unwrap();
        assert_eq!(rules.len(), 1);
        assert_eq!(rules[0].name, "Block evil");

        // -- import TOML as a new profile ----------------------------------------
        let resp = app
            .clone()
            .oneshot(request_with_token(
                "POST",
                "/v1/governance/import",
                &bob_tok,
                Some(json!({
                    "name": "Imported",
                    "toml": toml_text,
                })),
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::CREATED);
        let body = read_json(resp).await;
        assert_eq!(body["profile"]["name"], "Imported");
        assert_eq!(body["profile"]["summary"]["boundary_rules"], 1);

        // -- import rejects invalid TOML ------------------------------------------
        let resp = app
            .clone()
            .oneshot(request_with_token(
                "POST",
                "/v1/governance/import",
                &bob_tok,
                Some(json!({ "name": "Bad", "toml": "not valid <<<" })),
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::UNPROCESSABLE_ENTITY);

        // -- update and delete ------------------------------------------------------
        let resp = app
            .clone()
            .oneshot(request_with_token(
                "PUT",
                &format!("/v1/governance/profiles/{profile_id}"),
                &alice_tok,
                Some(json!({
                    "name": "Renamed template",
                    "description": "Updated",
                    "toml": toml_text,
                })),
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let body = read_json(resp).await;
        assert_eq!(body["profile"]["name"], "Renamed template");

        let resp = app
            .clone()
            .oneshot(request_with_token(
                "DELETE",
                &format!("/v1/governance/profiles/{profile_id}"),
                &alice_tok,
                None,
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);

        let resp = app
            .clone()
            .oneshot(request_with_token(
                "GET",
                "/v1/governance/profiles",
                &alice_tok,
                None,
            ))
            .await
            .unwrap();
        let body = read_json(resp).await;
        assert!(body["profiles"].as_array().unwrap().is_empty());
    }
}
