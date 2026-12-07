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

#[derive(Debug, Deserialize)]
pub(super) struct ProposalQuery {
    #[serde(default)]
    status: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ApproveProposalRequest {
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    body: Option<String>,
}

/// `GET /v1/skills/proposals`: list UID-scoped Teach-a-Task skill proposals.
pub(super) async fn list_skill_proposals(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
    Query(query): Query<ProposalQuery>,
) -> Result<Json<Value>> {
    let status = query.status.as_deref().unwrap_or("pending");
    let proposals = state.store.list_skill_proposals(&user.id, Some(status))?;
    Ok(Json(json!({ "proposals": proposals })))
}

/// `POST /v1/skills/proposals/{id}/approve`: review & promote a pending proposal
/// into `user_skills` (replacing an existing user-owned skill with the same slug
/// if present, while refusing shipped catalog collisions).
pub(super) async fn approve_skill_proposal(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
    Path(id): Path<String>,
    raw: axum::body::Bytes,
) -> Result<Json<Value>> {
    crate::util::validate_id(&id)?;
    let overrides: ApproveProposalRequest = if raw.iter().all(|b| b.is_ascii_whitespace()) {
        ApproveProposalRequest::default()
    } else {
        serde_json::from_slice(&raw)
            .map_err(|err| SeraError::Validation(format!("invalid approval payload: {err}")))?
    };
    let proposal = state
        .store
        .get_skill_proposal(&user.id, &id)?
        .ok_or_else(|| SeraError::NotFound(format!("skill proposal {id}")))?;
    if proposal.status != "pending" {
        return Err(SeraError::InvalidState(format!(
            "proposal {id} is already {}",
            proposal.status
        )));
    }
    let description = overrides
        .description
        .as_deref()
        .unwrap_or(&proposal.description);
    let instr = overrides.body.as_deref().unwrap_or(&proposal.body);
    state.runtime.scan_owner_output(&user.id, description)?;
    state.runtime.scan_owner_output(&user.id, instr)?;

    let fleet = state.runtime.fleet();
    if let Some((_, _)) = fleet.catalog().get(&proposal.slug) {
        return Err(SeraError::InvalidState(format!(
            "skill '{}' already exists in the shipped catalog",
            proposal.slug
        )));
    }
    let had_user_skill = state
        .store
        .list_user_skills(&user.id)?
        .into_iter()
        .any(|s| s.id == proposal.slug);
    let previous = if had_user_skill {
        state
            .store
            .list_user_skills(&user.id)?
            .into_iter()
            .find(|s| s.id == proposal.slug)
    } else {
        None
    };
    if had_user_skill {
        let _ = state.store.delete_user_skill(&user.id, &proposal.slug)?;
    }
    let created = match create_user_skill(
        &state.store,
        &user.id,
        &proposal.slug,
        description,
        Some(instr),
        state.runtime.policy(),
        fleet.catalog(),
    ) {
        Ok(c) => c,
        Err(err) => {
            if let Some(prev) = previous {
                let _ = create_user_skill(
                    &state.store,
                    &user.id,
                    &prev.id,
                    &prev.description,
                    Some(&prev.body),
                    state.runtime.policy(),
                    fleet.catalog(),
                );
            }
            return Err(err);
        }
    };
    let updated_proposal = state
        .store
        .decide_skill_proposal(&user.id, &id, "approved")?
        .ok_or_else(|| SeraError::InvalidState("proposal was already decided".into()))?;
    state.store.record_audit(
        &user.id,
        "skill.proposal_approved",
        None,
        None,
        None,
        None,
        Some(state.runtime.policy_version()),
        Some(&json!({
            "proposal_id": id,
            "slug": created.id,
        })),
    )?;
    let _ = state.store.append_event(
        &user.id,
        "skill.proposal_decided",
        &json!({
            "proposal_id": id,
            "slug": created.id,
            "status": "approved",
        }),
    );
    Ok(Json(json!({
        "proposal": updated_proposal,
        "skill": {
            "id": created.id,
            "name": created.name,
            "description": created.description,
            "user_owned": true,
        }
    })))
}

/// `POST /v1/skills/proposals/{id}/reject`: dismiss a pending proposal.
pub(super) async fn reject_skill_proposal(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
    Path(id): Path<String>,
) -> Result<Json<Value>> {
    crate::util::validate_id(&id)?;
    let existing = state
        .store
        .get_skill_proposal(&user.id, &id)?
        .ok_or_else(|| SeraError::NotFound(format!("skill proposal {id}")))?;
    if existing.status != "pending" {
        return Err(SeraError::InvalidState(format!(
            "proposal {id} is already {}",
            existing.status
        )));
    }
    let proposal = state
        .store
        .decide_skill_proposal(&user.id, &id, "rejected")?
        .ok_or_else(|| SeraError::InvalidState("proposal was already decided".into()))?;
    state.store.record_audit(
        &user.id,
        "skill.proposal_rejected",
        None,
        None,
        None,
        None,
        Some(state.runtime.policy_version()),
        Some(&json!({ "proposal_id": id, "slug": proposal.slug })),
    )?;
    let _ = state.store.append_event(
        &user.id,
        "skill.proposal_decided",
        &json!({
            "proposal_id": id,
            "slug": proposal.slug,
            "status": "rejected",
        }),
    );
    Ok(Json(json!({ "proposal": proposal })))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::tests::{app, mint_for, read_json, request_with_token};
    use axum::http::StatusCode;
    use tower::ServiceExt;

    #[tokio::test]
    async fn skill_proposals_approve_reject_and_uid_isolation() {
        let (app, _config, store) = app();
        let alice = store
            .create_user("sub-sp-a", "spa@example.example", "Alice")
            .unwrap();
        let bob = store
            .create_user("sub-sp-b", "spb@example.example", "Bob")
            .unwrap();
        let alice_tok = mint_for(&store, &alice.id, "sp-alice");
        let bob_tok = mint_for(&store, &bob.id, "sp-bob");

        let p1 = store
            .create_skill_proposal(
                &alice.id,
                "invoice-audit",
                "Invoice Audit",
                "Validate PDF invoices before export",
                "# Invoice Audit\n\nCheck totals then format table.",
                "Captured from chat",
                Some("dir:main"),
                Some("analyst"),
            )
            .unwrap();
        let p2 = store
            .create_skill_proposal(
                &alice.id,
                "noise-skill",
                "Noise",
                "Unused draft",
                "# Noise\n\nSteps.",
                "Test reject",
                None,
                None,
            )
            .unwrap();

        // Bob cannot list, approve, or reject Alice's proposals.
        let bob_list = app
            .clone()
            .oneshot(request_with_token(
                "GET",
                "/v1/skills/proposals?status=pending",
                &bob_tok,
                None,
            ))
            .await
            .unwrap();
        assert!(
            read_json(bob_list).await["proposals"]
                .as_array()
                .unwrap()
                .is_empty()
        );

        let bob_approve = app
            .clone()
            .oneshot(request_with_token(
                "POST",
                &format!("/v1/skills/proposals/{}/approve", p1.id),
                &bob_tok,
                None,
            ))
            .await
            .unwrap();
        assert_eq!(bob_approve.status(), StatusCode::NOT_FOUND);

        // Alice approves p1 with an edited description -> promotes to user_skills.
        let approve = app
            .clone()
            .oneshot(request_with_token(
                "POST",
                &format!("/v1/skills/proposals/{}/approve", p1.id),
                &alice_tok,
                Some(json!({"description": "Verified invoice validation workflow"})),
            ))
            .await
            .unwrap();
        assert_eq!(approve.status(), StatusCode::OK);
        let app_json = read_json(approve).await;
        assert_eq!(app_json["proposal"]["status"], "approved");
        assert_eq!(app_json["skill"]["id"], "invoice-audit");
        assert_eq!(
            store.list_user_skills(&alice.id).unwrap()[0].description,
            "Verified invoice validation workflow"
        );
        assert!(store.list_user_skills(&bob.id).unwrap().is_empty());

        // Alice rejects p2.
        let reject = app
            .clone()
            .oneshot(request_with_token(
                "POST",
                &format!("/v1/skills/proposals/{}/reject", p2.id),
                &alice_tok,
                None,
            ))
            .await
            .unwrap();
        assert_eq!(reject.status(), StatusCode::OK);
        assert_eq!(read_json(reject).await["proposal"]["status"], "rejected");
    }
}
