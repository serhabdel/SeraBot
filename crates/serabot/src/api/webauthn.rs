//! WebAuthn passkey step-up HTTP endpoints (0.75.6, Pillar 5).
//!
//! These routes let a member register a platform passkey and then confirm a
//! `ApprovalRiskTier::Critical` approval with a WebAuthn assertion instead of
//! a single tap. Members without a registered passkey never see these flows
//! and keep the existing single-tap approval.
//!
//! Every ceremony uses a short-lived, single-use challenge stored in
//! `webauthn_challenges`; the challenge is consumed (deleted) on verify so it
//! can never be replayed. All mutations are audited.

use super::*;
use crate::gateway::{ApprovalRiskTier, Decision, approval_risk_tier};
use crate::store_webauthn::{CHALLENGE_KIND_ASSERTION, CHALLENGE_KIND_REGISTRATION};
use crate::webauthn::{self, RelyingParty};

pub fn routes() -> Router<Arc<ApiState>> {
    Router::new()
        .route("/v1/webauthn/register/options", post(register_options))
        .route("/v1/webauthn/register/verify", post(register_verify))
        .route("/v1/webauthn/credentials", get(list_credentials))
        .route("/v1/webauthn/credentials/{id}", delete(delete_credential))
        .route("/v1/webauthn/assert/options", post(assert_options))
        .route("/v1/webauthn/assert/verify", post(assert_verify))
        .route(
            "/v1/approvals/{id}/webauthn-confirm",
            post(webauthn_confirm),
        )
}

fn relying_party(state: &ApiState) -> RelyingParty {
    state
        .config
        .webauthn
        .relying_party(&state.config.server.bind)
}

fn require_enabled(state: &ApiState) -> Result<()> {
    if !state.config.webauthn.enabled {
        return Err(SeraError::Forbidden(
            "webauthn passkey step-up is disabled on this server".into(),
        ));
    }
    Ok(())
}

/// Parse a JSON body that may be empty (options endpoints tolerate `{}` or no
/// body at all).
fn parse_optional_body<T: serde::de::DeserializeOwned + Default>(
    body: &axum::body::Bytes,
) -> Result<T> {
    if body.is_empty() {
        return Ok(T::default());
    }
    serde_json::from_slice(body)
        .map_err(|error| SeraError::Validation(format!("invalid JSON body: {error}")))
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct AssertOptionsRequest {
    #[serde(default)]
    approval_id: Option<String>,
}

#[derive(Debug, Deserialize)]
pub(super) struct RegisterVerifyRequest {
    credential: Value,
    #[serde(default)]
    name: Option<String>,
}

#[derive(Debug, Deserialize)]
pub(super) struct AssertVerifyRequest {
    credential: Value,
}

/// `POST /v1/webauthn/register/options`: begin passkey registration.
pub(super) async fn register_options(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
    body: axum::body::Bytes,
) -> Result<Json<Value>> {
    require_enabled(&state)?;
    let _: Value = parse_optional_body(&body)?;
    let rp = relying_party(&state);
    let challenge = webauthn::generate_challenge();
    let expires_at = Utc::now() + state.config.webauthn.challenge_ttl();
    state.store.save_challenge(
        &challenge,
        &user.id,
        CHALLENGE_KIND_REGISTRATION,
        None,
        expires_at,
    )?;
    let existing = state.store.list_webauthn_credentials(&user.id)?;
    let exclude: Vec<String> = existing.iter().map(|c| c.credential_id.clone()).collect();
    let record = state
        .store
        .get_user(&user.id)?
        .ok_or_else(|| SeraError::NotFound(format!("user {}", user.id)))?;
    let options = webauthn::registration_options(
        &rp,
        &challenge,
        &user.id,
        &record.email,
        &record.display_name,
        &exclude,
    );
    Ok(Json(json!({ "options": options })))
}

/// `POST /v1/webauthn/register/verify`: complete passkey registration.
pub(super) async fn register_verify(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
    Json(request): Json<RegisterVerifyRequest>,
) -> Result<(StatusCode, Json<Value>)> {
    require_enabled(&state)?;
    let rp = relying_party(&state);
    let challenge = webauthn::extract_client_challenge(&request.credential)?;
    let consumed = state
        .store
        .consume_challenge(&challenge)?
        .ok_or_else(|| SeraError::Validation("unknown or expired challenge".into()))?;
    if consumed.user_id != user.id || consumed.kind != CHALLENGE_KIND_REGISTRATION {
        return Err(SeraError::Validation(
            "challenge does not match this registration".into(),
        ));
    }
    let verified = webauthn::verify_registration(&rp, &request.credential, &challenge)?;
    let name = request.name.unwrap_or_default();
    let row = state.store.save_webauthn_credential(
        &user.id,
        &verified.credential_id_b64,
        &verified.public_key_b64,
        &name,
        verified.counter,
    )?;
    state.store.record_audit(
        &user.id,
        "webauthn.credential.registered",
        None,
        None,
        None,
        None,
        Some(state.runtime.policy_version()),
        Some(&json!({ "credential_row_id": row.id, "name": row.name })),
    )?;
    Ok((StatusCode::CREATED, Json(json!({ "credential": row }))))
}

/// `GET /v1/webauthn/credentials`: list the acting user's passkeys.
pub(super) async fn list_credentials(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
) -> Result<Json<Value>> {
    let credentials = state.store.list_webauthn_credentials(&user.id)?;
    Ok(Json(json!({ "credentials": credentials })))
}

/// `DELETE /v1/webauthn/credentials/{id}`: remove one of the acting user's
/// passkeys.
pub(super) async fn delete_credential(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
    Path(id): Path<String>,
) -> Result<Json<Value>> {
    crate::util::validate_id(&id)?;
    let deleted = state.store.delete_webauthn_credential(&user.id, &id)?;
    if !deleted {
        return Err(SeraError::NotFound(format!("webauthn credential {id}")));
    }
    state.store.record_audit(
        &user.id,
        "webauthn.credential.deleted",
        None,
        None,
        None,
        None,
        Some(state.runtime.policy_version()),
        Some(&json!({ "credential_row_id": id })),
    )?;
    Ok(Json(json!({ "deleted": true })))
}

/// `POST /v1/webauthn/assert/options`: begin an assertion ceremony. When
/// `approval_id` is supplied the challenge is bound to that approval and the
/// assertion must be completed through `/v1/approvals/{id}/webauthn-confirm`.
pub(super) async fn assert_options(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
    body: axum::body::Bytes,
) -> Result<Json<Value>> {
    require_enabled(&state)?;
    let request: AssertOptionsRequest = parse_optional_body(&body)?;
    if let Some(approval_id) = request.approval_id.as_deref() {
        crate::util::validate_id(approval_id)?;
        // The approval must exist, be pending, and belong to the acting user.
        let approval = state.store.get_approval(&user.id, approval_id)?;
        if approval.state != crate::domain::ApprovalState::Pending.as_str() {
            return Err(SeraError::InvalidState(format!(
                "approval is {}",
                approval.state
            )));
        }
    }
    let rp = relying_party(&state);
    let challenge = webauthn::generate_challenge();
    let expires_at = Utc::now() + state.config.webauthn.challenge_ttl();
    state.store.save_challenge(
        &challenge,
        &user.id,
        CHALLENGE_KIND_ASSERTION,
        request.approval_id.as_deref(),
        expires_at,
    )?;
    let credentials = state.store.list_webauthn_credentials(&user.id)?;
    let allow: Vec<String> = credentials
        .iter()
        .map(|c| c.credential_id.clone())
        .collect();
    if allow.is_empty() {
        return Err(SeraError::InvalidState(
            "no passkey registered; register one first".into(),
        ));
    }
    let options = webauthn::assertion_options(&rp, &challenge, &allow);
    Ok(Json(json!({ "options": options })))
}

/// Shared assertion verification: consume the challenge, check it belongs to
/// the acting user and the expected kind, verify the signature against the
/// stored credential, and persist the new counter. Returns the consumed
/// challenge payload (for the approval-confirm path) and the credential id.
async fn verify_assertion_ceremony(
    state: &ApiState,
    user: &ActingUser,
    credential: &Value,
) -> Result<(crate::store_webauthn::ConsumedChallenge, String)> {
    let rp = relying_party(state);
    let challenge = webauthn::extract_client_challenge(credential)?;
    let consumed = state
        .store
        .consume_challenge(&challenge)?
        .ok_or_else(|| SeraError::Validation("unknown or expired challenge".into()))?;
    if consumed.user_id != user.id || consumed.kind != CHALLENGE_KIND_ASSERTION {
        return Err(SeraError::Validation(
            "challenge does not match this assertion".into(),
        ));
    }
    let credential_id = webauthn::extract_credential_id(credential)?;
    let stored = state
        .store
        .get_webauthn_credential(&user.id, &credential_id)
        .map_err(|_| SeraError::Validation("unknown passkey".into()))?;
    let verified = webauthn::verify_assertion(
        &rp,
        credential,
        &stored.public_key,
        stored.counter,
        &challenge,
    )?;
    state.store.update_credential_counter(
        &user.id,
        &credential_id,
        verified.new_counter,
        Utc::now(),
    )?;
    state.store.record_audit(
        &user.id,
        "webauthn.assertion.verified",
        None,
        None,
        consumed.approval_id.as_deref(),
        None,
        Some(state.runtime.policy_version()),
        Some(&json!({ "credential_row_id": stored.id, "counter": verified.new_counter })),
    )?;
    Ok((consumed, credential_id))
}

/// `POST /v1/webauthn/assert/verify`: verify a standalone assertion (proof of
/// possession). Challenges bound to an approval must go through
/// `/v1/approvals/{id}/webauthn-confirm` instead.
pub(super) async fn assert_verify(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
    Json(request): Json<AssertVerifyRequest>,
) -> Result<Json<Value>> {
    require_enabled(&state)?;
    let (consumed, credential_id) =
        verify_assertion_ceremony(&state, &user, &request.credential).await?;
    if consumed.approval_id.is_some() {
        return Err(SeraError::Validation(
            "this challenge is bound to an approval; use /v1/approvals/{id}/webauthn-confirm"
                .into(),
        ));
    }
    Ok(Json(
        json!({ "verified": true, "credential_id": credential_id }),
    ))
}

/// `POST /v1/approvals/{id}/webauthn-confirm`: verify a WebAuthn assertion
/// bound to this approval, then approve it. This is the only path that
/// approves a Critical approval for a member who has a passkey registered.
pub(super) async fn webauthn_confirm(
    State(state): State<Arc<ApiState>>,
    Extension(user): Extension<ActingUser>,
    Path(id): Path<String>,
    Json(request): Json<AssertVerifyRequest>,
) -> Result<Json<Value>> {
    require_enabled(&state)?;
    crate::util::validate_id(&id)?;
    let approval = state.store.get_approval(&user.id, &id)?;
    if approval_risk_tier(&approval.tool) != ApprovalRiskTier::Critical {
        return Err(SeraError::Validation(
            "webauthn step-up only applies to critical approvals".into(),
        ));
    }
    let (consumed, _credential_id) =
        verify_assertion_ceremony(&state, &user, &request.credential).await?;
    if consumed.approval_id.as_deref() != Some(id.as_str()) {
        return Err(SeraError::Validation(
            "assertion challenge is not bound to this approval".into(),
        ));
    }
    let result = state
        .runtime
        .handle_approval(&user.id, &id, Decision::Once)
        .await?;
    Ok(Json(json!({
        "approval_id": result.approval.id,
        "approval_state": result.approval.state,
        "action_id": result.action.id,
        "action_status": result.action.status,
        "resume_task": result.resume_task,
        "webauthn_confirmed": true,
    })))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::tests::{app_with_policy, mint_for, read_json, request_with_token};
    use crate::store_webauthn::CHALLENGE_KIND_ASSERTION;
    use p256::ecdsa::{Signature, SigningKey, signature::Signer};
    use rand::RngCore;
    use sha2::{Digest, Sha256};
    use tower::ServiceExt;

    /// The relying party the test harness derives from the default config
    /// (`server.bind = 127.0.0.1:8787`, `webauthn.rp_id = localhost`).
    fn test_rp() -> RelyingParty {
        RelyingParty {
            id: "localhost".into(),
            name: "SeraBot".into(),
            origin: "http://localhost:8787".into(),
        }
    }

    // ---------------------------------------------------- CBOR crafting --

    fn cbor_bytes(bytes: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        if bytes.len() <= 23 {
            out.push(0x40 | bytes.len() as u8);
        } else {
            out.push(0x58);
            out.push(bytes.len() as u8);
        }
        out.extend_from_slice(bytes);
        out
    }

    fn cbor_text(text: &str) -> Vec<u8> {
        let mut out = vec![0x60 | text.len() as u8];
        out.extend_from_slice(text.as_bytes());
        out
    }

    fn cose_ec2_key(verifying: &p256::ecdsa::VerifyingKey) -> Vec<u8> {
        let point = verifying.to_encoded_point(false);
        let sec1 = point.as_bytes();
        let (x, y) = (&sec1[1..33], &sec1[33..65]);
        let mut out = vec![0xA5];
        out.extend([0x01, 0x02]); // 1: 2 (kty EC2)
        out.extend([0x03, 0x26]); // 3: -7 (ES256)
        out.extend([0x20, 0x01]); // -1: 1 (P-256)
        out.push(0x21);
        out.extend(cbor_bytes(x)); // -2: x
        out.push(0x22);
        out.extend(cbor_bytes(y)); // -3: y
        out
    }

    fn der_encode_signature(raw: &[u8; 64]) -> Vec<u8> {
        fn der_int(bytes: &[u8]) -> Vec<u8> {
            let mut b = bytes;
            while b.len() > 1 && b[0] == 0x00 {
                b = &b[1..];
            }
            let pad = b[0] & 0x80 != 0;
            let mut out = vec![0x02, (b.len() + usize::from(pad)) as u8];
            if pad {
                out.push(0x00);
            }
            out.extend_from_slice(b);
            out
        }
        let r = der_int(&raw[..32]);
        let s = der_int(&raw[32..]);
        let mut out = vec![0x30, (r.len() + s.len()) as u8];
        out.extend_from_slice(&r);
        out.extend_from_slice(&s);
        out
    }

    struct TestKey {
        signing: SigningKey,
        cose_public_key: Vec<u8>,
        credential_id: Vec<u8>,
    }

    fn generate_key() -> TestKey {
        let signing = SigningKey::random(&mut rand::rngs::OsRng);
        let cose_public_key = cose_ec2_key(signing.verifying_key());
        let mut credential_id = [0u8; 32];
        rand::rngs::OsRng.fill_bytes(&mut credential_id);
        TestKey {
            signing,
            cose_public_key,
            credential_id: credential_id.to_vec(),
        }
    }

    fn client_data_json(kind: &str, challenge: &str) -> Vec<u8> {
        serde_json::to_vec(&json!({
            "type": kind,
            "challenge": challenge,
            "origin": test_rp().origin,
            "crossOrigin": false,
        }))
        .unwrap()
    }

    /// Build registration authenticator data with attested credential data.
    fn registration_auth_data(key: &TestKey) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&Sha256::digest(test_rp().id.as_bytes()));
        out.push(0x45); // UP | UV | AT
        out.extend_from_slice(&0u32.to_be_bytes()); // signCount
        out.extend_from_slice(&[0u8; 16]); // aaguid
        out.extend_from_slice(&(key.credential_id.len() as u16).to_be_bytes());
        out.extend_from_slice(&key.credential_id);
        out.extend_from_slice(&key.cose_public_key);
        out
    }

    /// Craft a `fmt=none` attestationObject for registration.
    fn craft_attestation_object(key: &TestKey) -> Vec<u8> {
        let auth_data = registration_auth_data(key);
        let mut out = vec![0xA3]; // map(3)
        out.extend(cbor_text("fmt"));
        out.extend(cbor_text("none"));
        out.extend(cbor_text("attStmt"));
        out.push(0xA0); // empty map
        out.extend(cbor_text("authData"));
        out.extend(cbor_bytes(&auth_data));
        out
    }

    fn craft_registration(key: &TestKey, challenge: &str) -> Value {
        let client_data = client_data_json("webauthn.create", challenge);
        json!({
            "id": webauthn::b64url_encode(&key.credential_id),
            "rawId": webauthn::b64url_encode(&key.credential_id),
            "type": "public-key",
            "response": {
                "attestationObject": webauthn::b64url_encode(&craft_attestation_object(key)),
                "clientDataJSON": webauthn::b64url_encode(&client_data),
            }
        })
    }

    fn craft_assertion(key: &TestKey, challenge: &str, counter: u32) -> Value {
        let rp = test_rp();
        let mut auth_data = Vec::new();
        auth_data.extend_from_slice(&Sha256::digest(rp.id.as_bytes()));
        auth_data.push(0x05); // UP | UV
        auth_data.extend_from_slice(&counter.to_be_bytes());
        let client_data = client_data_json("webauthn.get", challenge);
        let client_data_hash = Sha256::digest(&client_data);
        let mut signed = auth_data.clone();
        signed.extend_from_slice(&client_data_hash);
        let signature: Signature = key.signing.sign(&signed);
        let raw_bytes = signature.to_bytes();
        let mut raw = [0u8; 64];
        raw.copy_from_slice(raw_bytes.as_slice());
        json!({
            "id": webauthn::b64url_encode(&key.credential_id),
            "rawId": webauthn::b64url_encode(&key.credential_id),
            "type": "public-key",
            "response": {
                "authenticatorData": webauthn::b64url_encode(&auth_data),
                "clientDataJSON": webauthn::b64url_encode(&client_data),
                "signature": webauthn::b64url_encode(&der_encode_signature(&raw)),
            }
        })
    }

    // ------------------------------------------------------------ tests --

    async fn register_passkey(app: &Router, token: &str, key: &TestKey, name: &str) -> Value {
        let options_resp = app
            .clone()
            .oneshot(request_with_token(
                "POST",
                "/v1/webauthn/register/options",
                token,
                Some(json!({})),
            ))
            .await
            .unwrap();
        assert_eq!(options_resp.status(), StatusCode::OK);
        let options = read_json(options_resp).await;
        let challenge = options["options"]["challenge"].as_str().unwrap().to_owned();
        let credential = craft_registration(key, &challenge);
        let verify_resp = app
            .clone()
            .oneshot(request_with_token(
                "POST",
                "/v1/webauthn/register/verify",
                token,
                Some(json!({ "credential": credential, "name": name })),
            ))
            .await
            .unwrap();
        assert_eq!(verify_resp.status(), StatusCode::CREATED);
        read_json(verify_resp).await
    }

    #[tokio::test]
    async fn challenge_is_single_use_and_expires() {
        let policy = crate::policy::Policy::empty();
        let (_app, _config, store) = app_with_policy(true, policy);
        let alice = store
            .create_user("sub-wa-c", "c@example.example", "C")
            .unwrap();

        // Single-use: a consumed challenge cannot be consumed again.
        let challenge = webauthn::generate_challenge();
        store
            .save_challenge(
                &challenge,
                &alice.id,
                CHALLENGE_KIND_ASSERTION,
                None,
                Utc::now() + chrono::Duration::minutes(5),
            )
            .unwrap();
        let first = store.consume_challenge(&challenge).unwrap();
        assert!(first.is_some());
        assert_eq!(first.unwrap().user_id, alice.id);
        let second = store.consume_challenge(&challenge).unwrap();
        assert!(second.is_none(), "challenge must be single-use");

        // Expiry: an expired challenge is consumed but yields nothing.
        let expired = webauthn::generate_challenge();
        store
            .save_challenge(
                &expired,
                &alice.id,
                CHALLENGE_KIND_ASSERTION,
                None,
                Utc::now() - chrono::Duration::minutes(1),
            )
            .unwrap();
        assert!(store.consume_challenge(&expired).unwrap().is_none());

        // Cleanup removes expired rows.
        let live = webauthn::generate_challenge();
        store
            .save_challenge(
                &live,
                &alice.id,
                CHALLENGE_KIND_REGISTRATION,
                None,
                Utc::now() + chrono::Duration::minutes(5),
            )
            .unwrap();
        let stale = webauthn::generate_challenge();
        store
            .save_challenge(
                &stale,
                &alice.id,
                CHALLENGE_KIND_REGISTRATION,
                None,
                Utc::now() - chrono::Duration::minutes(1),
            )
            .unwrap();
        let removed = store.cleanup_expired_challenges().unwrap();
        assert!(removed >= 1);
        // The live challenge survives cleanup.
        assert!(store.consume_challenge(&live).unwrap().is_some());
    }

    #[tokio::test]
    async fn credential_crud_is_uid_scoped() {
        let policy = crate::policy::Policy::empty();
        let (_app, _config, store) = app_with_policy(true, policy);
        let alice = store
            .create_user("sub-wa-a", "a@example.example", "Alice")
            .unwrap();
        let bob = store
            .create_user("sub-wa-b", "b@example.example", "Bob")
            .unwrap();

        let row = store
            .save_webauthn_credential(&alice.id, "cred-alice", "pubkey-alice", "Alice key", 0)
            .unwrap();
        store
            .save_webauthn_credential(&bob.id, "cred-bob", "pubkey-bob", "Bob key", 0)
            .unwrap();

        // Lists are scoped.
        assert_eq!(store.list_webauthn_credentials(&alice.id).unwrap().len(), 1);
        assert_eq!(store.list_webauthn_credentials(&bob.id).unwrap().len(), 1);
        assert!(store.has_webauthn_credentials(&alice.id).unwrap());

        // Bob cannot read Alice's credential by credential id.
        assert!(
            store
                .get_webauthn_credential(&bob.id, "cred-alice")
                .is_err()
        );
        assert!(
            store
                .get_webauthn_credential(&alice.id, "cred-alice")
                .is_ok()
        );

        // Bob cannot delete Alice's row.
        assert!(!store.delete_webauthn_credential(&bob.id, &row.id).unwrap());
        assert!(
            store
                .get_webauthn_credential(&alice.id, "cred-alice")
                .is_ok()
        );

        // Counter update is scoped and persists.
        store
            .update_credential_counter(&alice.id, "cred-alice", 7, Utc::now())
            .unwrap();
        assert_eq!(
            store
                .get_webauthn_credential(&alice.id, "cred-alice")
                .unwrap()
                .counter,
            7
        );
        // Bob's counter update does not touch Alice's row.
        store
            .update_credential_counter(&bob.id, "cred-alice", 99, Utc::now())
            .unwrap();
        assert_eq!(
            store
                .get_webauthn_credential(&alice.id, "cred-alice")
                .unwrap()
                .counter,
            7
        );

        // Alice deletes her own row.
        assert!(
            store
                .delete_webauthn_credential(&alice.id, &row.id)
                .unwrap()
        );
        assert!(!store.has_webauthn_credentials(&alice.id).unwrap());
    }

    #[tokio::test]
    async fn gateway_enforcement_requires_step_up_only_for_critical_with_passkey() {
        let policy = crate::policy::Policy::empty();
        let (app, _config, store) = app_with_policy(true, policy.clone());
        let alice = store
            .create_user("sub-wa-ga", "ga@example.example", "Alice")
            .unwrap();
        let bob = store
            .create_user("sub-wa-gb", "gb@example.example", "Bob")
            .unwrap();
        let alice_tok = mint_for(&store, &alice.id, "wa-ga");
        let bob_tok = mint_for(&store, &bob.id, "wa-gb");

        // Alice registers a passkey (directly, no ceremony needed here).
        store
            .save_webauthn_credential(&alice.id, "cred-a", "pubkey-a", "Alice key", 0)
            .unwrap();

        // Helper to create a pending approval for a tool.
        let make_approval = |user_id: &str, tool: &str| {
            let task = store
                .enqueue_task(
                    user_id,
                    "chat",
                    "main",
                    &json!({"prompt":"hi"}),
                    0,
                    Utc::now(),
                )
                .unwrap();
            let action = store
                .create_action(
                    user_id,
                    tool,
                    Some(&task.id),
                    None,
                    "{}",
                    "h1",
                    None,
                    None,
                    policy.version(),
                )
                .unwrap();
            store
                .create_approval(
                    user_id,
                    &action.id,
                    tool,
                    "Do thing",
                    Utc::now() + chrono::Duration::minutes(10),
                )
                .unwrap()
        };

        // Critical tool (mail_send) for Alice (has passkey).
        let critical_alice = make_approval(&alice.id, "mail_send");
        // Critical tool for Bob (no passkey).
        let critical_bob = make_approval(&bob.id, "mail_send");
        // Standard tool for Alice (has passkey).
        let standard_alice = make_approval(&alice.id, "recall_memory");

        // List reflects webauthn_required correctly.
        let alice_list = app
            .clone()
            .oneshot(request_with_token("GET", "/v1/approvals", &alice_tok, None))
            .await
            .unwrap();
        let alice_json = read_json(alice_list).await;
        let find = |id: &str| {
            alice_json["approvals"]
                .as_array()
                .unwrap()
                .iter()
                .find(|a| a["id"] == id)
                .unwrap()
                .clone()
        };
        assert_eq!(find(&critical_alice.id)["webauthn_required"], json!(true));
        assert_eq!(find(&critical_alice.id)["risk_tier"], json!("critical"));
        assert_eq!(find(&standard_alice.id)["webauthn_required"], json!(false));

        let bob_list = app
            .clone()
            .oneshot(request_with_token("GET", "/v1/approvals", &bob_tok, None))
            .await
            .unwrap();
        let bob_json = read_json(bob_list).await;
        assert_eq!(bob_json["approvals"][0]["webauthn_required"], json!(false));

        // Alice's single-tap decide on the Critical approval is rejected.
        let decide = app
            .clone()
            .oneshot(request_with_token(
                "POST",
                &format!("/v1/approvals/{}/decide", critical_alice.id),
                &alice_tok,
                Some(json!({"decision": "once"})),
            ))
            .await
            .unwrap();
        assert_eq!(decide.status(), StatusCode::FORBIDDEN);

        // ...but she can still DENY it without step-up.
        let deny = app
            .clone()
            .oneshot(request_with_token(
                "POST",
                &format!("/v1/approvals/{}/decide", critical_alice.id),
                &alice_tok,
                Some(json!({"decision": "deny"})),
            ))
            .await
            .unwrap();
        assert_eq!(deny.status(), StatusCode::OK);

        // Bob (no passkey) keeps the single-tap flow on a Critical approval.
        let bob_decide = app
            .clone()
            .oneshot(request_with_token(
                "POST",
                &format!("/v1/approvals/{}/decide", critical_bob.id),
                &bob_tok,
                Some(json!({"decision": "once"})),
            ))
            .await
            .unwrap();
        assert_eq!(bob_decide.status(), StatusCode::OK);

        // Alice's Standard approval is not step-up gated.
        let std_decide = app
            .clone()
            .oneshot(request_with_token(
                "POST",
                &format!("/v1/approvals/{}/decide", standard_alice.id),
                &alice_tok,
                Some(json!({"decision": "once"})),
            ))
            .await
            .unwrap();
        assert_eq!(std_decide.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn end_to_end_registration_assertion_and_approval_confirm() {
        let policy = crate::policy::Policy::empty();
        let (app, _config, store) = app_with_policy(true, policy.clone());
        let alice = store
            .create_user("sub-wa-e2e", "e2e@example.example", "Alice")
            .unwrap();
        let alice_tok = mint_for(&store, &alice.id, "wa-e2e");
        let key = generate_key();

        // Register a passkey through the full ceremony.
        let registered = register_passkey(&app, &alice_tok, &key, "My Passkey").await;
        assert_eq!(registered["credential"]["name"], json!("My Passkey"));
        let row_id = registered["credential"]["id"].as_str().unwrap().to_owned();

        // List shows it; the public key is never serialized.
        let list = app
            .clone()
            .oneshot(request_with_token(
                "GET",
                "/v1/webauthn/credentials",
                &alice_tok,
                None,
            ))
            .await
            .unwrap();
        let list_json = read_json(list).await;
        assert_eq!(list_json["credentials"].as_array().unwrap().len(), 1);
        assert!(list_json["credentials"][0].get("public_key").is_none());

        // Create a Critical approval.
        let task = store
            .enqueue_task(
                &alice.id,
                "chat",
                "main",
                &json!({"prompt":"hi"}),
                0,
                Utc::now(),
            )
            .unwrap();
        let action = store
            .create_action(
                &alice.id,
                "mail_send",
                Some(&task.id),
                None,
                "{}",
                "h1",
                None,
                None,
                policy.version(),
            )
            .unwrap();
        let approval = store
            .create_approval(
                &alice.id,
                &action.id,
                "mail_send",
                "Send email",
                Utc::now() + chrono::Duration::minutes(10),
            )
            .unwrap();

        // Begin an assertion bound to the approval.
        let options_resp = app
            .clone()
            .oneshot(request_with_token(
                "POST",
                "/v1/webauthn/assert/options",
                &alice_tok,
                Some(json!({ "approval_id": approval.id })),
            ))
            .await
            .unwrap();
        assert_eq!(options_resp.status(), StatusCode::OK);
        let options = read_json(options_resp).await;
        let challenge = options["options"]["challenge"].as_str().unwrap().to_owned();
        assert_eq!(
            options["options"]["allowCredentials"][0]["id"],
            json!(webauthn::b64url_encode(&key.credential_id))
        );

        // Single-tap decide is rejected.
        let decide = app
            .clone()
            .oneshot(request_with_token(
                "POST",
                &format!("/v1/approvals/{}/decide", approval.id),
                &alice_tok,
                Some(json!({"decision": "once"})),
            ))
            .await
            .unwrap();
        assert_eq!(decide.status(), StatusCode::FORBIDDEN);

        // Confirm with a real signed assertion.
        let assertion = craft_assertion(&key, &challenge, 1);
        let confirm = app
            .clone()
            .oneshot(request_with_token(
                "POST",
                &format!("/v1/approvals/{}/webauthn-confirm", approval.id),
                &alice_tok,
                Some(json!({ "credential": assertion })),
            ))
            .await
            .unwrap();
        assert_eq!(confirm.status(), StatusCode::OK);
        let confirm_json = read_json(confirm).await;
        assert_eq!(confirm_json["webauthn_confirmed"], json!(true));
        assert_eq!(confirm_json["approval_state"], json!("approved_once"));

        // The counter was persisted (anti-replay).
        let stored = store
            .get_webauthn_credential(&alice.id, &webauthn::b64url_encode(&key.credential_id))
            .unwrap();
        assert_eq!(stored.counter, 1);

        // Replaying the same assertion now fails (challenge consumed + counter).
        let options_resp2 = app
            .clone()
            .oneshot(request_with_token(
                "POST",
                "/v1/webauthn/assert/options",
                &alice_tok,
                Some(json!({})),
            ))
            .await
            .unwrap();
        let challenge2 = read_json(options_resp2).await["options"]["challenge"]
            .as_str()
            .unwrap()
            .to_owned();
        // Same counter (1) as stored -> anti-replay rejects.
        let replay = craft_assertion(&key, &challenge2, 1);
        let replay_resp = app
            .clone()
            .oneshot(request_with_token(
                "POST",
                "/v1/webauthn/assert/verify",
                &alice_tok,
                Some(json!({ "credential": replay })),
            ))
            .await
            .unwrap();
        assert_eq!(replay_resp.status(), StatusCode::UNPROCESSABLE_ENTITY);

        // A fresh counter succeeds on the standalone verify.
        let options_resp3 = app
            .clone()
            .oneshot(request_with_token(
                "POST",
                "/v1/webauthn/assert/options",
                &alice_tok,
                Some(json!({})),
            ))
            .await
            .unwrap();
        let challenge3 = read_json(options_resp3).await["options"]["challenge"]
            .as_str()
            .unwrap()
            .to_owned();
        let fresh = craft_assertion(&key, &challenge3, 2);
        let fresh_resp = app
            .clone()
            .oneshot(request_with_token(
                "POST",
                "/v1/webauthn/assert/verify",
                &alice_tok,
                Some(json!({ "credential": fresh })),
            ))
            .await
            .unwrap();
        assert_eq!(fresh_resp.status(), StatusCode::OK);

        // Delete the passkey.
        let delete = app
            .clone()
            .oneshot(request_with_token(
                "DELETE",
                &format!("/v1/webauthn/credentials/{row_id}"),
                &alice_tok,
                None,
            ))
            .await
            .unwrap();
        assert_eq!(delete.status(), StatusCode::OK);
        assert!(!store.has_webauthn_credentials(&alice.id).unwrap());
    }
}
