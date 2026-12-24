//! Desktop side of the local folder relay (see `local_relay`).
//!
//! The desktop long-polls for work and answers it. All routes act for the
//! authenticated user only.
//!
//! The poll also carries the desktop's computer control session, when one is
//! live (see `computer_control`). There is no route that starts a session.

use super::*;
use crate::computer_control::{ComputerReport, publish_changes, report_and_watch};
use crate::local_relay::{LocalRoot, MAX_RESULT_BYTES, RelayResult};

pub(super) fn routes() -> Router<Arc<ApiState>> {
    Router::new()
        .route("/v1/local/poll", post(local_poll))
        .route("/v1/local/result/{id}", post(local_result))
        .route("/v1/local/status", get(local_status))
        .route("/v1/local/computer/stop", post(local_computer_stop))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct PollRequest {
    #[serde(default)]
    roots: Vec<LocalRoot>,
    #[serde(default)]
    wait_secs: u64,
    /// The desktop's live computer control session. Older desktops never send
    /// it; missing means there is none.
    #[serde(default)]
    computer: Option<ComputerReport>,
}

/// Register the desktop's allowlisted roots (id, label, mode) and wait up to
/// `wait_secs` for one request. An empty `roots` list switches local folders
/// off for this user.
pub(super) async fn local_poll(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
    Json(request): Json<PollRequest>,
) -> Result<Json<Value>> {
    let wait = Duration::from_secs(request.wait_secs.min(25));
    report_and_watch(&state.local, &state.store, &user.id, request.computer)?;
    let next = state.local.poll(&user.id, request.roots, wait).await?;
    Ok(Json(json!({"request": next})))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ResultRequest {
    ok: bool,
    #[serde(default)]
    text: Option<String>,
    #[serde(default)]
    error: Option<String>,
}

pub(super) async fn local_result(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
    Path(id): Path<String>,
    Json(request): Json<ResultRequest>,
) -> Result<Json<Value>> {
    if id.len() > 64 || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
        return Err(SeraError::Validation("invalid request id".into()));
    }
    if request.text.as_deref().map_or(0, str::len) > MAX_RESULT_BYTES {
        return Err(SeraError::Validation("local result is too large".into()));
    }
    let accepted = state.local.complete(
        &user.id,
        &id,
        RelayResult {
            ok: request.ok,
            text: request.text,
            error: request.error,
        },
    );
    if !accepted {
        return Err(SeraError::NotFound("local request".into()));
    }
    Ok(Json(json!({"accepted": true})))
}

/// Whether the user's desktop is online, which roots it registered, and its
/// computer control session.
pub(super) async fn local_status(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
) -> Json<Value> {
    let computer = state.local.computer_view(&user.id);
    publish_changes(&state.local, &state.store, &user.id);
    Json(json!({
        "online": state.local.online(&user.id),
        "roots": state.local.roots(&user.id),
        "computer": computer,
    }))
}

/// Remote stop for the user's own computer control session. It ends here at
/// once; the desktop is told on its next poll.
pub(super) async fn local_computer_stop(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
) -> Json<Value> {
    let stopped = state.local.stop_computer(&user.id);
    publish_changes(&state.local, &state.store, &user.id);
    Json(json!({"stopped": stopped}))
}
