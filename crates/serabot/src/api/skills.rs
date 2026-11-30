use super::*;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct CreateSkillRequest {
    id: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    body: Option<String>,
}

pub(super) async fn list_skills(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
) -> Result<Json<Value>> {
    let fleet = state.runtime.fleet();
    let skills = fleet
        .catalog()
        .effective(&state.store, &user.id)?
        .summaries();
    let body = json!({ "skills": skills });
    state
        .runtime
        .scan_owner_output(&user.id, &body.to_string())?;
    Ok(Json(body))
}

pub(super) async fn create_skill_pack(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
    Json(request): Json<CreateSkillRequest>,
) -> Result<Json<Value>> {
    state.runtime.scan_owner_output(&user.id, &request.id)?;
    state
        .runtime
        .scan_owner_output(&user.id, &request.description)?;
    if let Some(body) = &request.body {
        state.runtime.scan_owner_output(&user.id, body)?;
    }
    let fleet = state.runtime.fleet();
    let created = create_user_skill(
        &state.store,
        &user.id,
        &request.id,
        &request.description,
        request.body.as_deref(),
        state.runtime.policy(),
        fleet.catalog(),
    )?;
    if let Err(error) = state.store.record_audit(
        &user.id,
        "skill.created",
        None,
        None,
        None,
        None,
        Some(state.runtime.policy_version()),
        Some(&json!({
            "id": created.id,
            "name": created.name,
            "scope": "user",
        })),
    ) {
        let _ = state.store.delete_user_skill(&user.id, &created.id);
        return Err(error);
    }
    Ok(Json(json!({
        "skill": {
            "id": created.id,
            "name": created.name,
            "description": created.description,
            "file": format!("user_skills/{}/SKILL.md", created.id),
            "live": false,
        }
    })))
}

pub(super) async fn get_skill(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
    Path(id): Path<String>,
) -> Result<Json<Value>> {
    let fleet = state.runtime.fleet();
    let catalog = fleet.catalog().effective(&state.store, &user.id)?;
    let (summary, body) = catalog
        .get(&id)
        .ok_or_else(|| SeraError::NotFound(format!("skill {id}")))?;
    state.runtime.scan_owner_output(&user.id, &body)?;
    let user_owned = state
        .store
        .list_user_skills(&user.id)?
        .into_iter()
        .any(|s| s.id == id);
    Ok(Json(json!({
        "skill": {
            "id": summary.id,
            "name": summary.name,
            "description": summary.description,
            "body": body,
            "user_owned": user_owned,
        }
    })))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct UpdateSkillRequest {
    description: String,
    #[serde(default)]
    body: Option<String>,
}

pub(super) async fn update_skill(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
    Path(id): Path<String>,
    Json(request): Json<UpdateSkillRequest>,
) -> Result<Json<Value>> {
    state
        .runtime
        .scan_owner_output(&user.id, &request.description)?;
    if let Some(body) = &request.body {
        state.runtime.scan_owner_output(&user.id, body)?;
    }
    let user_owned = state
        .store
        .list_user_skills(&user.id)?
        .into_iter()
        .any(|s| s.id == id);
    if !user_owned {
        return Err(SeraError::NotFound(format!("user skill {id}")));
    }
    let _ = state.store.delete_user_skill(&user.id, &id)?;
    let fleet = state.runtime.fleet();
    let updated = create_user_skill(
        &state.store,
        &user.id,
        &id,
        &request.description,
        request.body.as_deref(),
        state.runtime.policy(),
        fleet.catalog(),
    )?;
    state.store.record_audit(
        &user.id,
        "skill.updated",
        None,
        None,
        None,
        None,
        Some(state.runtime.policy_version()),
        Some(&json!({"id": updated.id})),
    )?;
    Ok(Json(json!({
        "skill": {
            "id": updated.id,
            "name": updated.name,
            "description": updated.description,
            "user_owned": true,
        }
    })))
}

pub(super) async fn delete_skill(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
    Path(id): Path<String>,
) -> Result<Json<Value>> {
    if !state.store.delete_user_skill(&user.id, &id)? {
        return Err(SeraError::NotFound(format!("user skill {id}")));
    }
    state.store.record_audit(
        &user.id,
        "skill.deleted",
        None,
        None,
        None,
        None,
        Some(state.runtime.policy_version()),
        Some(&json!({"id": id})),
    )?;
    Ok(Json(json!({"deleted": id})))
}
