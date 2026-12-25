//! Tests for the WebAuthn ceremony module (0.75.6).
//!
//! The crypto is exercised for real: each test generates a fresh P-256 key,
//! builds the COSE key and authenticator data by hand, signs the assertion
//! with the private key, and runs the same verification the server performs.
//! No browser or hardware authenticator is required.

use super::*;
use p256::ecdsa::{Signature, SigningKey, signature::Signer};
use serde_json::json;

fn test_rp() -> RelyingParty {
    RelyingParty {
        id: "localhost".into(),
        name: "SeraBot".into(),
        origin: "http://localhost:8787".into(),
    }
}

// ----------------------------------------------------------- CBOR helpers --

/// Encode a byte string (major type 2).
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

/// Encode a small unsigned integer (major type 0).
fn cbor_uint(value: u8) -> Vec<u8> {
    vec![value]
}

/// Encode a small negative integer (major type 1): -1 - n.
fn cbor_neg(n: u8) -> Vec<u8> {
    vec![0x20 | n]
}

/// Build the COSE EC2 (ES256) public key CBOR for a P-256 verifying key.
fn cose_ec2_key(verifying_key: &p256::ecdsa::VerifyingKey) -> Vec<u8> {
    let point = verifying_key.to_encoded_point(false);
    let sec1 = point.as_bytes();
    assert_eq!(sec1.len(), 65);
    assert_eq!(sec1[0], 0x04);
    let x = &sec1[1..33];
    let y = &sec1[33..65];
    let mut out = vec![0xA5]; // map(5)
    out.extend(cbor_uint(1));
    out.extend(cbor_uint(2)); // kty: EC2
    out.extend(cbor_uint(3));
    out.extend(cbor_neg(6)); // alg: -7 (ES256)
    out.extend(cbor_neg(0));
    out.extend(cbor_uint(1)); // crv: P-256
    out.extend(cbor_neg(1));
    out.extend(cbor_bytes(x)); // x
    out.extend(cbor_neg(2));
    out.extend(cbor_bytes(y)); // y
    out
}

/// DER-encode an ECDSA signature from raw r || s (64 bytes).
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

/// Build authenticator data: rpIdHash || flags || signCount (no attested data).
fn authenticator_data(rp: &RelyingParty, flags: u8, counter: u32) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&Sha256::digest(rp.id.as_bytes()));
    out.push(flags);
    out.extend_from_slice(&counter.to_be_bytes());
    out
}

fn client_data_json(kind: &str, challenge: &str, origin: &str) -> Vec<u8> {
    serde_json::to_vec(&json!({
        "type": kind,
        "challenge": challenge,
        "origin": origin,
        "crossOrigin": false,
    }))
    .unwrap()
}

/// A generated key plus its COSE public key, for crafting ceremonies.
struct TestKey {
    signing: SigningKey,
    cose_public_key: Vec<u8>,
    credential_id: Vec<u8>,
}

fn generate_key() -> TestKey {
    let signing = SigningKey::random(&mut rand::rngs::OsRng);
    let verifying = signing.verifying_key();
    let cose_public_key = cose_ec2_key(verifying);
    let mut credential_id = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut credential_id);
    TestKey {
        signing,
        cose_public_key,
        credential_id: credential_id.to_vec(),
    }
}

/// Craft a signed assertion response JSON for `key` over `challenge`.
fn craft_assertion(
    rp: &RelyingParty,
    key: &TestKey,
    challenge: &str,
    counter: u32,
    flags: u8,
) -> Value {
    let auth_data = authenticator_data(rp, flags, counter);
    let client_data = client_data_json("webauthn.get", challenge, &rp.origin);
    let client_data_hash = Sha256::digest(&client_data);
    let mut signed = auth_data.clone();
    signed.extend_from_slice(&client_data_hash);
    let signature: Signature = key.signing.sign(&signed);
    let raw_bytes = signature.to_bytes();
    let mut raw = [0u8; 64];
    raw.copy_from_slice(raw_bytes.as_slice());
    let der = der_encode_signature(&raw);
    json!({
        "id": b64url_encode(&key.credential_id),
        "rawId": b64url_encode(&key.credential_id),
        "type": "public-key",
        "response": {
            "authenticatorData": b64url_encode(&auth_data),
            "clientDataJSON": b64url_encode(&client_data),
            "signature": b64url_encode(&der),
        }
    })
}

// ------------------------------------------------------------------ tests --

#[test]
fn challenge_generation_is_unique_and_32_bytes() {
    let a = generate_challenge();
    let b = generate_challenge();
    assert_ne!(a, b);
    assert_eq!(b64url_decode(&a).unwrap().len(), 32);
    assert_eq!(b64url_decode(&b).unwrap().len(), 32);
}

#[test]
fn cbor_decodes_cose_ec2_key() {
    let key = generate_key();
    let (cose, consumed) = parse_cose_key(&key.cose_public_key).unwrap();
    assert_eq!(consumed, key.cose_public_key.len());
    match cose {
        CoseKey::Es256 { sec1_point } => {
            assert_eq!(sec1_point.len(), 65);
            assert_eq!(sec1_point[0], 0x04);
        }
        other => panic!("expected ES256 key, got {other:?}"),
    }
}

#[test]
fn cbor_rejects_truncated_and_indefinite() {
    // Truncated byte string.
    assert!(cbor_decode_prefix(&[0x58, 0x20, 0x01, 0x02]).is_err());
    // Indefinite-length array (0x9f) is rejected.
    assert!(cbor_decode_prefix(&[0x9f, 0xff]).is_err());
}

#[test]
fn der_signature_round_trips_through_parser() {
    // r with high bit set (needs 0x00 pad), s short.
    let mut raw = [0u8; 64];
    raw[0] = 0x80;
    raw[31] = 0x11;
    raw[32] = 0x22;
    let der = der_encode_signature(&raw);
    let parsed = der_ecdsa_to_raw(&der).unwrap();
    assert_eq!(&parsed[..], &raw[..]);
}

#[test]
fn es256_assertion_verifies_and_detects_tampering() {
    let rp = test_rp();
    let key = generate_key();
    let challenge = generate_challenge();
    let public_key_b64 = b64url_encode(&key.cose_public_key);

    let assertion = craft_assertion(
        &rp,
        &key,
        &challenge,
        1,
        FLAG_USER_PRESENT | FLAG_USER_VERIFIED,
    );
    let verified = verify_assertion(&rp, &assertion, &public_key_b64, 0, &challenge).unwrap();
    assert_eq!(verified.new_counter, 1);
    assert_eq!(
        verified.credential_id_b64,
        b64url_encode(&key.credential_id)
    );

    // Wrong challenge must fail.
    assert!(verify_assertion(&rp, &assertion, &public_key_b64, 0, &generate_challenge()).is_err());

    // Tampered signature must fail.
    let mut tampered = assertion.clone();
    tampered["response"]["signature"] = json!(b64url_encode(&[0u8; 70]));
    assert!(verify_assertion(&rp, &tampered, &public_key_b64, 0, &challenge).is_err());

    // Wrong origin must fail.
    let bad_origin = craft_assertion(
        &rp,
        &key,
        &challenge,
        1,
        FLAG_USER_PRESENT | FLAG_USER_VERIFIED,
    );
    let mut bad = bad_origin.clone();
    let client = client_data_json("webauthn.get", &challenge, "https://evil.example");
    bad["response"]["clientDataJSON"] = json!(b64url_encode(&client));
    assert!(verify_assertion(&rp, &bad, &public_key_b64, 0, &challenge).is_err());
}

#[test]
fn assertion_requires_user_verified_flag() {
    let rp = test_rp();
    let key = generate_key();
    let challenge = generate_challenge();
    let public_key_b64 = b64url_encode(&key.cose_public_key);
    // UP set but UV clear.
    let assertion = craft_assertion(&rp, &key, &challenge, 1, FLAG_USER_PRESENT);
    assert!(verify_assertion(&rp, &assertion, &public_key_b64, 0, &challenge).is_err());
}

#[test]
fn assertion_counter_anti_replay() {
    let rp = test_rp();
    let key = generate_key();
    let public_key_b64 = b64url_encode(&key.cose_public_key);

    // Stored counter 5, new counter 5 -> replay, reject.
    let challenge = generate_challenge();
    let assertion = craft_assertion(
        &rp,
        &key,
        &challenge,
        5,
        FLAG_USER_PRESENT | FLAG_USER_VERIFIED,
    );
    assert!(verify_assertion(&rp, &assertion, &public_key_b64, 5, &challenge).is_err());

    // Stored counter 5, new counter 4 -> reject.
    let challenge = generate_challenge();
    let assertion = craft_assertion(
        &rp,
        &key,
        &challenge,
        4,
        FLAG_USER_PRESENT | FLAG_USER_VERIFIED,
    );
    assert!(verify_assertion(&rp, &assertion, &public_key_b64, 5, &challenge).is_err());

    // Stored counter 5, new counter 6 -> accept.
    let challenge = generate_challenge();
    let assertion = craft_assertion(
        &rp,
        &key,
        &challenge,
        6,
        FLAG_USER_PRESENT | FLAG_USER_VERIFIED,
    );
    assert!(verify_assertion(&rp, &assertion, &public_key_b64, 5, &challenge).is_ok());

    // Both zero (authenticator without counters) -> accept.
    let challenge = generate_challenge();
    let assertion = craft_assertion(
        &rp,
        &key,
        &challenge,
        0,
        FLAG_USER_PRESENT | FLAG_USER_VERIFIED,
    );
    assert!(verify_assertion(&rp, &assertion, &public_key_b64, 0, &challenge).is_ok());
}

#[test]
fn registration_options_and_assertion_options_shape() {
    let rp = test_rp();
    let challenge = generate_challenge();
    let reg = registration_options(&rp, &challenge, "user-1", "a@example.com", "Alice", &[]);
    assert_eq!(reg["challenge"], json!(challenge));
    assert_eq!(reg["rp"]["id"], json!("localhost"));
    assert_eq!(reg["user"]["name"], json!("a@example.com"));
    assert_eq!(reg["pubKeyCredParams"][0]["alg"], json!(-7));

    let assertion = assertion_options(&rp, &challenge, &["cred-1".to_string()]);
    assert_eq!(assertion["rpId"], json!("localhost"));
    assert_eq!(assertion["allowCredentials"][0]["id"], json!("cred-1"));
    assert_eq!(assertion["userVerification"], json!("required"));
}

#[test]
fn relying_party_origin_derivation() {
    let config = crate::config::WebAuthnConfig::default();
    let rp = config.relying_party("127.0.0.1:8787");
    assert_eq!(rp.id, "localhost");
    assert_eq!(rp.origin, "http://localhost:8787");
    let rp = config.relying_party("127.0.0.1:9000");
    assert_eq!(rp.origin, "http://localhost:9000");
    // Explicit origin wins.
    let config = crate::config::WebAuthnConfig {
        origin: "https://serabot.example.com".into(),
        ..Default::default()
    };
    let rp = config.relying_party("127.0.0.1:8787");
    assert_eq!(rp.origin, "https://serabot.example.com");
    // Challenge TTL is clamped to the 5-minute ceiling.
    let config = crate::config::WebAuthnConfig {
        challenge_ttl_minutes: 60,
        ..Default::default()
    };
    assert_eq!(config.challenge_ttl(), chrono::Duration::minutes(5));
}
