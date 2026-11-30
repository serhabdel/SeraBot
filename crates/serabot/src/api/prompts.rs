//! Per-user saved prompt templates (`/v1/prompts/*`).
//!
//! Exposed in Desktop and Mobile slash-command pickers so members can reuse
//! structured prompts with optional `{{variable}}` placeholders and target bot.

use super::*;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct UpsertPromptRequest {
    slash: String,
    title: String,
    body: String,
    #[serde(default)]
    bot_name: Option<String>,
}

pub(super) async fn list_prompts(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
) -> Result<Json<Value>> {
    let rows = state.store.list_prompt_templates(&user.id)?;
    let mut prompts = Vec::with_capacity(rows.len());
    for row in rows {
        let title = if state
            .runtime
            .scan_owner_output(&user.id, &row.title)
            .is_err()
        {
            "[Withheld]".to_owned()
        } else {
            row.title
        };
        let body = if state
            .runtime
            .scan_owner_output(&user.id, &row.body)
            .is_err()
        {
            "[Content withheld by policy]".to_owned()
        } else {
            row.body
        };
        prompts.push(json!({
            "id": row.id,
            "slash": row.slash,
            "title": title,
            "body": body,
            "bot_name": row.bot_name,
            "created_at": row.created_at,
            "updated_at": row.updated_at,
        }));
    }
    Ok(Json(json!({ "prompts": prompts })))
}

pub(super) async fn upsert_prompt(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
    Json(request): Json<UpsertPromptRequest>,
) -> Result<Json<Value>> {
    state.runtime.scan_owner_output(&user.id, &request.title)?;
    state.runtime.scan_owner_output(&user.id, &request.body)?;
    if let Some(bot) = request.bot_name.as_deref() {
        let trimmed = bot.trim();
        if !trimmed.is_empty() && !safe_bot_label(trimmed) {
            return Err(SeraError::Validation("invalid bot name".into()));
        }
    }
    let bot_name = request
        .bot_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let row = state.store.upsert_prompt_template(
        &user.id,
        &request.slash,
        &request.title,
        &request.body,
        bot_name,
    )?;
    state.store.record_audit(
        &user.id,
        "prompt.saved",
        None,
        None,
        None,
        None,
        Some(state.runtime.policy_version()),
        Some(&json!({"slash": row.slash, "bot_name": row.bot_name})),
    )?;
    Ok(Json(json!({
        "prompt": {
            "id": row.id,
            "slash": row.slash,
            "title": row.title,
            "body": row.body,
            "bot_name": row.bot_name,
            "created_at": row.created_at,
            "updated_at": row.updated_at,
        }
    })))
}

pub(super) async fn delete_prompt(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
    Path(slash): Path<String>,
) -> Result<Json<Value>> {
    let removed = state.store.delete_prompt_template(&user.id, &slash)?;
    if !removed {
        return Err(SeraError::NotFound(format!("prompt {slash}")));
    }
    state.store.record_audit(
        &user.id,
        "prompt.deleted",
        None,
        None,
        None,
        None,
        Some(state.runtime.policy_version()),
        Some(&json!({"slash": slash})),
    )?;
    Ok(Json(json!({ "deleted": slash })))
}
