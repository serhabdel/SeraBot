use super::*;

#[derive(Debug, Deserialize)]
pub(super) struct MessageRequest {
    conversation_id: String,
    text: String,
    #[serde(default)]
    bot: Option<String>,
    /// Ids returned by `POST /v1/conversations/{id}/attachments`.
    #[serde(default)]
    attachments: Vec<String>,
}

pub(super) async fn send_message(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
    headers: HeaderMap,
    Json(request): Json<MessageRequest>,
) -> Result<Json<Value>> {
    validate_conversation_id(&request.conversation_id)?;
    // After a restart no live model list is loaded yet; load it before the
    // stored route is validated so a live-only model id is not rejected.
    state.runtime.ensure_model_catalogs(&user.id).await;
    let task = state.runtime.submit_text_attached(
        &user.id,
        &request.conversation_id,
        &request.text,
        request.bot.as_deref(),
        &request.attachments,
    )?;
    // Usage insights (0.67): which client started this turn. Best effort.
    let client = crate::usage_insights::client_from_headers(&headers);
    if let Err(error) = state.store.record_client_turn(&user.id, &task.id, client) {
        tracing::debug!(%error, "client turn not recorded");
    }
    Ok(Json(json!({"task": task_view(&task)})))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ModelQuery {
    conversation_id: String,
    bot: Option<String>,
}

pub(super) async fn models(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
    Query(query): Query<ModelQuery>,
) -> Result<Json<Value>> {
    validate_conversation_id(&query.conversation_id)?;
    if state
        .store
        .get_conversation(&user.id, &query.conversation_id)?
        .is_none()
        && state.store.conversation_exists(&query.conversation_id)?
    {
        return Err(SeraError::NotFound(format!(
            "conversation {}",
            query.conversation_id
        )));
    }
    state.runtime.refresh_model_catalogs(&user.id).await?;
    let bot = query.bot.as_deref().unwrap_or("main");
    let selection = state
        .runtime
        .model_selection(&user.id, &query.conversation_id, bot)?;
    let effective_selection =
        state
            .runtime
            .effective_model_selection(&user.id, &query.conversation_id, bot)?;
    let levels =
        state
            .runtime
            .conversation_thinking_levels(&user.id, &query.conversation_id, bot)?;
    Ok(Json(json!({
        "providers": state.runtime.model_catalog(&user.id)?,
        "entries": state.runtime.model_catalog_entries(&user.id)?,
        "selection": selection,
        "effective_selection": effective_selection,
        "thinking": {
            "level": state
                .runtime
                .conversation_thinking(&user.id, &query.conversation_id)?,
            "levels": levels,
        },
    })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ThinkingRequest {
    /// `off`, `low`, ... or `null` to go back to the model's default.
    #[serde(default)]
    level: Option<String>,
    #[serde(default)]
    bot: Option<String>,
}

/// `PUT /v1/conversations/{id}/thinking` - set the conversation's thinking
/// level. Only a level the current model accepts is stored.
pub(super) async fn set_thinking(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
    Path(id): Path<String>,
    Json(request): Json<ThinkingRequest>,
) -> Result<Json<Value>> {
    validate_conversation_id(&id)?;
    state.runtime.ensure_model_catalogs(&user.id).await;
    let bot = request.bot.as_deref().unwrap_or("main");
    let level = state.runtime.set_conversation_thinking(
        &user.id,
        &id,
        bot,
        request.level.as_deref().filter(|level| !level.is_empty()),
    )?;
    Ok(Json(json!({"thinking": {"level": level}})))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SelectModelRequest {
    provider: String,
    #[serde(default)]
    model: String,
    /// One of the member's own accounts for the provider; omitted means the
    /// provider's pool.
    #[serde(default)]
    account: Option<String>,
}

pub(super) async fn select_model(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
    Path(id): Path<String>,
    Json(request): Json<SelectModelRequest>,
) -> Result<Json<Value>> {
    validate_conversation_id(&id)?;
    state.runtime.refresh_model_catalogs(&user.id).await?;
    let selection = if request.provider == crate::model_router::AUTO_PROVIDER {
        ModelSelection::auto_mode()
    } else {
        let account = request.account.filter(|account| !account.is_empty());
        // An account id that is not the member's own is a plain 404.
        if let Some(account) = &account
            && state
                .accounts
                .get(&user.id, &request.provider, account)?
                .is_none()
        {
            return Err(SeraError::NotFound("account".into()));
        }
        ModelSelection {
            provider: request.provider,
            model: request.model,
            account,
        }
    };
    let selection = state.runtime.select_model(&user.id, &id, selection)?;
    Ok(Json(json!({"selection": selection})))
}

/// Raw owner audio, transcribed with the configured audio provider.
pub(super) async fn transcribe_audio(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
    headers: HeaderMap,
    body: Body,
) -> Response {
    let limit = crate::audio::DEFAULT_TELEGRAM_AUDIO_MAX_BYTES;
    let filename = headers
        .get("x-audio-filename")
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned);
    let Some(filename) = filename else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({
                "error": "X-Audio-Filename header is required",
                "code": "validation",
            })),
        )
            .into_response();
    };
    if filename.len() > 128
        || filename
            .chars()
            .any(|c| c.is_control() || matches!(c, '/' | '\\' | ':' | '"' | '\''))
    {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"error": "invalid audio filename", "code": "validation"})),
        )
            .into_response();
    }
    // Read the raw payload under the Telegram audio ceiling. The `Bytes`
    // extractor would apply axum's server-wide 2 MiB default limit instead,
    // so the body is read explicitly and an oversized payload is reported
    // with a message that names the limit.
    let body = match axum::body::to_bytes(body, limit as usize).await {
        Ok(body) => body,
        Err(_) => return audio_payload_too_large(limit),
    };
    if body.len() as u64 > limit {
        return audio_payload_too_large(limit);
    }
    if let crate::audio::AudioProviderState::Unavailable(message) =
        crate::audio::audio_provider_state(&state.config)
        && !crate::audio::user_can_transcribe(&state.config, &state.store, &user.id)
    {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"error": message, "code": "audio_unavailable"})),
        )
            .into_response();
    }
    match crate::audio::transcribe_audio_bytes_for_user(
        &state.config,
        &state.store,
        &user.id,
        &body,
        &filename,
    )
    .await
    {
        Ok(text) => {
            if let Err(error) = state.runtime.scan_owner_output(&user.id, &text) {
                return error.into_response();
            }
            // Pillar 3 (0.75.4): voice-note -> structured action pipeline.
            // Deterministically extract tasks / deadlines / draft replies from
            // the transcript and return them as STAGED drafts for the member to
            // confirm. Nothing is persisted or sent here — every action still
            // routes through the normal approval/task paths.
            let suggested_actions =
                crate::triage::extract_voice_actions(&text, chrono::Utc::now().timestamp());
            Json(json!({
                "text": text,
                "filename": filename,
                "bytes": body.len(),
                "suggested_actions": suggested_actions,
            }))
            .into_response()
        }
        Err(SeraError::Validation(message)) => (
            StatusCode::BAD_REQUEST,
            Json(json!({"error": message, "code": "validation"})),
        )
            .into_response(),
        Err(SeraError::Config(message)) => (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"error": message, "code": "audio_unavailable"})),
        )
            .into_response(),
        Err(error) => {
            warn!(%error, "audio transcription failed");
            (
                StatusCode::BAD_GATEWAY,
                Json(json!({"error": "transcription failed", "code": "audio_failed"})),
            )
                .into_response()
        }
    }
}

/// Clear, safe rejection for an audio payload above the documented ceiling.
/// The message names the limit and never echoes the payload.
pub(super) fn audio_payload_too_large(limit: u64) -> Response {
    (
        StatusCode::PAYLOAD_TOO_LARGE,
        Json(json!({
            "error": format!("audio payload exceeds the {limit} byte limit"),
            "code": "validation",
        })),
    )
        .into_response()
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SpeakRequest {
    text: String,
}

/// `POST /v1/audio/speak` — synthesize spoken audio for an owner-visible
/// reply ("Read aloud"), policy-scanned and bounded.
pub(super) async fn audio_speak(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
    Json(request): Json<SpeakRequest>,
) -> Response {
    let text = request.text.trim();
    if text.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"error": "text is required", "code": "validation"})),
        )
            .into_response();
    }
    if text.chars().count() > 4000 {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"error": "text must be at most 4000 characters", "code": "validation"})),
        )
            .into_response();
    }
    if let Err(error) = state.runtime.scan_owner_output(&user.id, text) {
        return error.into_response();
    }
    if let crate::audio::AudioProviderState::Unavailable(message) =
        crate::audio::speech_provider_state(&state.config)
        && !crate::audio::user_can_transcribe(&state.config, &state.store, &user.id)
    {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"error": message, "code": "audio_unavailable"})),
        )
            .into_response();
    }
    match crate::audio::synthesize_speech_for_user(&state.config, &state.store, &user.id, text)
        .await
    {
        Ok(bytes) => {
            let _ = state.store.record_audit(
                &user.id,
                "audio.speak",
                None,
                None,
                None,
                None,
                Some(state.runtime.policy_version()),
                Some(&json!({"chars": text.chars().count(), "bytes": bytes.len()})),
            );
            (
                StatusCode::OK,
                [(axum::http::header::CONTENT_TYPE, "audio/mpeg")],
                bytes,
            )
                .into_response()
        }
        Err(SeraError::Config(message)) => (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"error": message, "code": "audio_unavailable"})),
        )
            .into_response(),
        Err(error) => {
            warn!(%error, "speech synthesis failed");
            (
                StatusCode::BAD_GATEWAY,
                Json(json!({"error": "speech synthesis failed", "code": "audio_failed"})),
            )
                .into_response()
        }
    }
}
