//! WebAuthn Level 2 (W3C) server-side ceremonies for passkey step-up (0.75.6).
//!
//! This module implements the relying-party half of the WebAuthn registration
//! and authentication ceremonies so a member can confirm a
//! `ApprovalRiskTier::Critical` approval with a platform passkey (Windows
//! Hello, Touch ID, an Android biometric) instead of a single tap.
//!
//! The crypto is implemented directly on `p256` (ES256) and `rsa` (RS256)
//! with a small hand-rolled CBOR decoder, rather than pulling in the heavy
//! `webauthn-rs` stack. Only the definite-length, shortest-form CBOR subset
//! that CTAP2 canonical CBOR produces is accepted. EdDSA and the attestation
//! trust-chain formats (tpm, android-key, apple, fido-u2f) are not verified;
//! registration accepts the `none` and `packed` formats and the security of
//! the step-up rests on the assertion signature, which is always verified
//! against the stored public key bound to a fresh, single-use challenge.
//!
//! The module is deliberately free of any store or network access: every
//! function takes the expected challenge, origin and relying-party id as
//! arguments and returns parsed, verified values, so the ceremony logic is
//! unit-testable with a locally generated key and no browser.

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use rand::RngCore;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::error::{Result, SeraError};

/// COSE algorithm identifiers we can verify.
const COSE_ALG_ES256: i64 = -7;
const COSE_ALG_RS256: i64 = -257;
/// COSE key type identifiers.
const COSE_KTY_OKP: i64 = 1;
const COSE_KTY_EC2: i64 = 2;
const COSE_KTY_RSA: i64 = 3;
/// COSE EC2 curve identifier for P-256.
const COSE_CRV_P256: i64 = 1;

/// Authenticator data flags (WebAuthn L2 §6.1).
const FLAG_USER_PRESENT: u8 = 0x01;
const FLAG_USER_VERIFIED: u8 = 0x04;
const FLAG_ATTESTED_CREDENTIAL_DATA: u8 = 0x40;

/// ASN.1 DER DigestInfo prefix for SHA-256, used to build the RSASSA-PKCS1-v1_5
/// scheme without enabling the `oid` feature on `sha2`.
const SHA256_DIGEST_INFO_PREFIX: [u8; 19] = [
    0x30, 0x31, 0x30, 0x0d, 0x06, 0x09, 0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x01, 0x05,
    0x00, 0x04, 0x20,
];

/// The relying party, derived from the server configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelyingParty {
    /// RP ID — a bare host name (`localhost` for the desktop loopback server).
    pub id: String,
    /// Human-readable RP name shown by the authenticator.
    pub name: String,
    /// The exact web origin the client ceremonies run under.
    pub origin: String,
}

/// The result of a verified registration ceremony.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedRegistration {
    /// base64url credential id, as the authenticator returned it.
    pub credential_id_b64: String,
    /// base64url of the raw COSE_Key bytes for the credential public key.
    pub public_key_b64: String,
    /// The initial signature counter reported at registration.
    pub counter: u32,
}

/// The result of a verified assertion ceremony.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedAssertion {
    /// base64url credential id that produced the assertion.
    pub credential_id_b64: String,
    /// The new signature counter; callers persist it for anti-replay.
    pub new_counter: u32,
}

// ---------------------------------------------------------------- base64url --

pub fn b64url_encode(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

pub fn b64url_decode(text: &str) -> Result<Vec<u8>> {
    URL_SAFE_NO_PAD
        .decode(text)
        .map_err(|_| SeraError::Validation("invalid base64url value".into()))
}

/// Generate a fresh 32-byte challenge, base64url-encoded.
pub fn generate_challenge() -> String {
    let mut bytes = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    b64url_encode(&bytes)
}

fn validation(message: impl Into<String>) -> SeraError {
    SeraError::Validation(message.into())
}

// ------------------------------------------------------------- CBOR decoder --

/// A decoded CBOR value for the definite-length subset WebAuthn uses.
#[derive(Debug, Clone, PartialEq)]
enum Cbor {
    Unsigned(u64),
    Negative(i64),
    Bytes(Vec<u8>),
    Text(String),
    Array(Vec<Cbor>),
    Map(Vec<(Cbor, Cbor)>),
    Bool(bool),
    Null,
}

impl Cbor {
    fn as_i64(&self) -> Result<i64> {
        match self {
            Cbor::Unsigned(value) => {
                i64::try_from(*value).map_err(|_| validation("CBOR integer out of range"))
            }
            Cbor::Negative(value) => Ok(*value),
            _ => Err(validation("expected a CBOR integer")),
        }
    }

    fn as_bytes(&self) -> Result<&[u8]> {
        match self {
            Cbor::Bytes(bytes) => Ok(bytes),
            _ => Err(validation("expected a CBOR byte string")),
        }
    }

    fn as_text(&self) -> Result<&str> {
        match self {
            Cbor::Text(text) => Ok(text),
            _ => Err(validation("expected a CBOR text string")),
        }
    }

    /// Look up a map entry by integer key (COSE keys use negative int keys).
    fn get_int(&self, key: i64) -> Option<&Cbor> {
        match self {
            Cbor::Map(entries) => entries.iter().find_map(|(k, v)| {
                let matches = match k {
                    Cbor::Unsigned(u) => i64::try_from(*u).ok() == Some(key),
                    Cbor::Negative(n) => *n == key,
                    _ => false,
                };
                matches.then_some(v)
            }),
            _ => None,
        }
    }

    /// Look up a map entry by text key (attestationObject uses text keys).
    fn get_text(&self, key: &str) -> Option<&Cbor> {
        match self {
            Cbor::Map(entries) => entries.iter().find_map(|(k, v)| match k {
                Cbor::Text(t) if t == key => Some(v),
                _ => None,
            }),
            _ => None,
        }
    }
}

struct CborDecoder<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> CborDecoder<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, pos: 0 }
    }

    fn read_u8(&mut self) -> Result<u8> {
        let byte = self
            .bytes
            .get(self.pos)
            .copied()
            .ok_or_else(|| validation("unexpected end of CBOR data"))?;
        self.pos += 1;
        Ok(byte)
    }

    fn read_exact(&mut self, len: usize) -> Result<&'a [u8]> {
        if self.pos + len > self.bytes.len() {
            return Err(validation("unexpected end of CBOR data"));
        }
        let slice = &self.bytes[self.pos..self.pos + len];
        self.pos += len;
        Ok(slice)
    }

    /// Read the additional-information argument (0..=27 direct/short forms).
    fn read_argument(&mut self, info: u8) -> Result<u64> {
        match info {
            0..=23 => Ok(u64::from(info)),
            24 => Ok(u64::from(self.read_u8()?)),
            25 => {
                let bytes = self.read_exact(2)?;
                Ok(u64::from(u16::from_be_bytes([bytes[0], bytes[1]])))
            }
            26 => {
                let bytes = self.read_exact(4)?;
                Ok(u64::from(u32::from_be_bytes([
                    bytes[0], bytes[1], bytes[2], bytes[3],
                ])))
            }
            27 => {
                let bytes = self.read_exact(8)?;
                Ok(u64::from_be_bytes([
                    bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
                ]))
            }
            // Indefinite-length (31) and reserved forms are rejected: CTAP2
            // canonical CBOR always uses definite lengths.
            _ => Err(validation("unsupported CBOR additional information")),
        }
    }

    fn decode_value(&mut self) -> Result<Cbor> {
        let initial = self.read_u8()?;
        let major = initial >> 5;
        let info = initial & 0x1f;
        match major {
            0 => Ok(Cbor::Unsigned(self.read_argument(info)?)),
            1 => {
                let n = self.read_argument(info)?;
                // Negative integer: -1 - n. Guard the i64 conversion.
                let value = i64::try_from(n)
                    .ok()
                    .and_then(|n| n.checked_neg())
                    .and_then(|n| n.checked_sub(1))
                    .ok_or_else(|| validation("CBOR negative integer out of range"))?;
                Ok(Cbor::Negative(value))
            }
            2 => {
                let len = self.read_argument(info)? as usize;
                Ok(Cbor::Bytes(self.read_exact(len)?.to_vec()))
            }
            3 => {
                let len = self.read_argument(info)? as usize;
                let bytes = self.read_exact(len)?;
                let text = std::str::from_utf8(bytes)
                    .map_err(|_| validation("invalid UTF-8 in CBOR text string"))?;
                Ok(Cbor::Text(text.to_owned()))
            }
            4 => {
                let len = self.read_argument(info)? as usize;
                let mut items = Vec::with_capacity(len.min(64));
                for _ in 0..len {
                    items.push(self.decode_value()?);
                }
                Ok(Cbor::Array(items))
            }
            5 => {
                let len = self.read_argument(info)? as usize;
                let mut entries = Vec::with_capacity(len.min(64));
                for _ in 0..len {
                    let key = self.decode_value()?;
                    let value = self.decode_value()?;
                    entries.push((key, value));
                }
                Ok(Cbor::Map(entries))
            }
            6 => {
                // Tag: read the tag number, then the tagged value (returned
                // as-is; WebAuthn does not rely on tag semantics here).
                let _tag = self.read_argument(info)?;
                self.decode_value()
            }
            7 => match info {
                20 => Ok(Cbor::Bool(false)),
                21 => Ok(Cbor::Bool(true)),
                22 | 23 => Ok(Cbor::Null),
                _ => Err(validation("unsupported CBOR simple/float value")),
            },
            _ => Err(validation("unsupported CBOR major type")),
        }
    }
}

/// Decode exactly one CBOR value from the front of `bytes`, returning the
/// value and the number of bytes consumed (so a COSE key embedded in
/// authenticator data can be sliced out).
fn cbor_decode_prefix(bytes: &[u8]) -> Result<(Cbor, usize)> {
    let mut decoder = CborDecoder::new(bytes);
    let value = decoder.decode_value()?;
    Ok((value, decoder.pos))
}

// ------------------------------------------------------------ COSE key parse --

/// A parsed COSE public key, ready for signature verification.
#[derive(Debug, Clone)]
enum CoseKey {
    /// P-256 public key: uncompressed SEC1 point bytes (0x04 || x || y).
    Es256 { sec1_point: Vec<u8> },
    /// RSA public key: big-endian modulus and exponent.
    Rs256 { modulus: Vec<u8>, exponent: Vec<u8> },
}

/// Parse a COSE_Key CBOR map into a verifiable public key.
fn parse_cose_key(bytes: &[u8]) -> Result<(CoseKey, usize)> {
    let (value, consumed) = cbor_decode_prefix(bytes)?;
    let kty = value
        .get_int(1)
        .ok_or_else(|| validation("COSE key missing kty (1)"))?
        .as_i64()?;
    let alg = value
        .get_int(3)
        .ok_or_else(|| validation("COSE key missing alg (3)"))?
        .as_i64()?;
    match (kty, alg) {
        (COSE_KTY_EC2, COSE_ALG_ES256) => {
            let crv = value
                .get_int(-1)
                .ok_or_else(|| validation("COSE EC2 key missing crv (-1)"))?
                .as_i64()?;
            if crv != COSE_CRV_P256 {
                return Err(validation("unsupported COSE curve (only P-256)"));
            }
            let x = value
                .get_int(-2)
                .ok_or_else(|| validation("COSE EC2 key missing x (-2)"))?
                .as_bytes()?;
            let y = value
                .get_int(-3)
                .ok_or_else(|| validation("COSE EC2 key missing y (-3)"))?
                .as_bytes()?;
            if x.len() != 32 || y.len() != 32 {
                return Err(validation("invalid P-256 coordinate length"));
            }
            let mut sec1_point = Vec::with_capacity(65);
            sec1_point.push(0x04);
            sec1_point.extend_from_slice(x);
            sec1_point.extend_from_slice(y);
            Ok((CoseKey::Es256 { sec1_point }, consumed))
        }
        (COSE_KTY_RSA, COSE_ALG_RS256) => {
            let modulus = value
                .get_int(-1)
                .ok_or_else(|| validation("COSE RSA key missing n (-1)"))?
                .as_bytes()?
                .to_vec();
            let exponent = value
                .get_int(-2)
                .ok_or_else(|| validation("COSE RSA key missing e (-2)"))?
                .as_bytes()?
                .to_vec();
            if modulus.is_empty() || exponent.is_empty() {
                return Err(validation("invalid RSA modulus/exponent"));
            }
            Ok((CoseKey::Rs256 { modulus, exponent }, consumed))
        }
        (COSE_KTY_OKP, _) => Err(validation(
            "EdDSA (OKP) credentials are not supported for step-up",
        )),
        _ => Err(validation(format!(
            "unsupported COSE key type/algorithm (kty={kty}, alg={alg})"
        ))),
    }
}

// ------------------------------------------------------- client data (JSON) --

/// Validate `clientDataJSON` and return its base64url challenge. The ceremony
/// type and origin are checked against the expected values here so callers
/// only ever see a validated challenge.
fn parse_client_data_challenge(
    client_data_json: &[u8],
    expected_type: &str,
    rp: &RelyingParty,
) -> Result<String> {
    let value: Value = serde_json::from_slice(client_data_json)
        .map_err(|_| validation("clientDataJSON is not valid JSON"))?;
    let ceremony_type = value
        .get("type")
        .and_then(Value::as_str)
        .ok_or_else(|| validation("clientDataJSON missing type"))?;
    if ceremony_type != expected_type {
        return Err(validation(format!(
            "unexpected ceremony type {ceremony_type:?}, expected {expected_type:?}"
        )));
    }
    let origin = value
        .get("origin")
        .and_then(Value::as_str)
        .ok_or_else(|| validation("clientDataJSON missing origin"))?;
    if origin != rp.origin {
        return Err(validation(
            "clientDataJSON origin does not match the RP origin",
        ));
    }
    value
        .get("challenge")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| validation("clientDataJSON missing challenge"))
}

// ------------------------------------------------------ authenticator data --

/// Parsed authenticator data (the binary `authData` structure).
struct AuthenticatorData {
    rp_id_hash: [u8; 32],
    sign_count: u32,
    /// Present when the AT flag is set (registration).
    attested: Option<AttestedCredentialData>,
}

struct AttestedCredentialData {
    credential_id: Vec<u8>,
    /// Raw COSE_Key bytes.
    public_key: Vec<u8>,
}

fn parse_authenticator_data(bytes: &[u8], expect_attested: bool) -> Result<AuthenticatorData> {
    if bytes.len() < 37 {
        return Err(validation("authenticator data too short"));
    }
    let mut rp_id_hash = [0u8; 32];
    rp_id_hash.copy_from_slice(&bytes[0..32]);
    let flags = bytes[32];
    let sign_count = u32::from_be_bytes([bytes[33], bytes[34], bytes[35], bytes[36]]);

    if flags & FLAG_USER_PRESENT == 0 {
        return Err(validation("user-present flag not set"));
    }
    if flags & FLAG_USER_VERIFIED == 0 {
        return Err(validation(
            "user-verified flag not set (step-up requires UV)",
        ));
    }

    let has_attested = flags & FLAG_ATTESTED_CREDENTIAL_DATA != 0;
    if expect_attested && !has_attested {
        return Err(validation("attested credential data flag not set"));
    }

    let attested = if has_attested {
        // aaguid(16) || credentialIdLength(2 BE) || credentialId || COSE key
        let rest = &bytes[37..];
        if rest.len() < 18 {
            return Err(validation("attested credential data too short"));
        }
        let credential_id_len = u16::from_be_bytes([rest[16], rest[17]]) as usize;
        let id_start = 18;
        let id_end = id_start + credential_id_len;
        if rest.len() < id_end {
            return Err(validation("credential id overruns authenticator data"));
        }
        let credential_id = rest[id_start..id_end].to_vec();
        let cose_bytes = &rest[id_end..];
        if cose_bytes.is_empty() {
            return Err(validation("missing credential public key"));
        }
        let (_, consumed) = cbor_decode_prefix(cose_bytes)?;
        let public_key = cose_bytes[..consumed].to_vec();
        Some(AttestedCredentialData {
            credential_id,
            public_key,
        })
    } else {
        None
    };

    Ok(AuthenticatorData {
        rp_id_hash,
        sign_count,
        attested,
    })
}

fn verify_rp_id_hash(auth: &AuthenticatorData, rp: &RelyingParty) -> Result<()> {
    let expected = Sha256::digest(rp.id.as_bytes());
    if auth.rp_id_hash != expected.as_slice() {
        return Err(validation("rpIdHash does not match the relying party id"));
    }
    Ok(())
}

// --------------------------------------------------------- SE signature verify --

/// Minimal ASN.1 DER parser for an ECDSA signature (SEQUENCE of two INTEGERs),
/// returning the fixed-width 64-byte r || s encoding `p256` expects.
fn der_ecdsa_to_raw(der: &[u8]) -> Result<[u8; 64]> {
    let mut pos = 0usize;
    let read = |pos: &mut usize, len: usize| -> Result<&[u8]> {
        if *pos + len > der.len() {
            return Err(validation("truncated DER signature"));
        }
        let slice = &der[*pos..*pos + len];
        *pos += len;
        Ok(slice)
    };
    // SEQUENCE tag + length (short or long form).
    if read(&mut pos, 1)?[0] != 0x30 {
        return Err(validation("DER signature is not a SEQUENCE"));
    }
    let first_len = read(&mut pos, 1)?[0];
    if first_len & 0x80 != 0 {
        let num_len_bytes = (first_len & 0x7f) as usize;
        if num_len_bytes == 0 || num_len_bytes > 2 {
            return Err(validation("unsupported DER length form"));
        }
        read(&mut pos, num_len_bytes)?;
    }
    let mut scalars = Vec::with_capacity(2);
    for _ in 0..2 {
        if read(&mut pos, 1)?[0] != 0x02 {
            return Err(validation("DER signature integer expected"));
        }
        let int_len = read(&mut pos, 1)?[0] as usize;
        let int_bytes = read(&mut pos, int_len)?;
        // Strip leading zero padding, then left-pad to 32 bytes.
        let stripped: &[u8] = {
            let mut s = int_bytes;
            while s.len() > 1 && s[0] == 0x00 {
                s = &s[1..];
            }
            s
        };
        if stripped.len() > 32 {
            return Err(validation("DER signature integer too large"));
        }
        let mut fixed = [0u8; 32];
        fixed[32 - stripped.len()..].copy_from_slice(stripped);
        scalars.push(fixed);
    }
    let mut raw = [0u8; 64];
    raw[..32].copy_from_slice(&scalars[0]);
    raw[32..].copy_from_slice(&scalars[1]);
    Ok(raw)
}

/// Verify a WebAuthn assertion signature over `authenticatorData ||
/// SHA-256(clientDataJSON)` against a stored COSE public key.
fn verify_assertion_signature(
    cose_key: &CoseKey,
    authenticator_data: &[u8],
    client_data_json: &[u8],
    signature: &[u8],
) -> Result<()> {
    let client_data_hash = Sha256::digest(client_data_json);
    let mut signed = Vec::with_capacity(authenticator_data.len() + 32);
    signed.extend_from_slice(authenticator_data);
    signed.extend_from_slice(&client_data_hash);

    match cose_key {
        CoseKey::Es256 { sec1_point } => {
            use p256::ecdsa::{Signature, VerifyingKey, signature::Verifier};
            let key = VerifyingKey::from_sec1_bytes(sec1_point)
                .map_err(|_| validation("invalid P-256 public key"))?;
            let raw = der_ecdsa_to_raw(signature)?;
            let sig = Signature::from_slice(&raw)
                .map_err(|_| validation("invalid ES256 signature encoding"))?;
            key.verify(&signed, &sig)
                .map_err(|_| validation("ES256 signature verification failed"))?;
            Ok(())
        }
        CoseKey::Rs256 { modulus, exponent } => {
            let n = rsa::BigUint::from_bytes_be(modulus);
            let e = rsa::BigUint::from_bytes_be(exponent);
            let key =
                rsa::RsaPublicKey::new(n, e).map_err(|_| validation("invalid RSA public key"))?;
            let hashed = Sha256::digest(&signed);
            let scheme = rsa::Pkcs1v15Sign {
                hash_len: Some(32),
                prefix: SHA256_DIGEST_INFO_PREFIX.to_vec().into_boxed_slice(),
            };
            key.verify(scheme, &hashed, signature)
                .map_err(|_| validation("RS256 signature verification failed"))?;
            Ok(())
        }
    }
}

// ------------------------------------------------------- options generation --

/// Build the `PublicKeyCredentialCreationOptions` JSON for registration.
pub fn registration_options(
    rp: &RelyingParty,
    challenge_b64: &str,
    user_id: &str,
    user_name: &str,
    user_display: &str,
    exclude_credentials: &[String],
) -> Value {
    let exclude: Vec<Value> = exclude_credentials
        .iter()
        .map(|id| json!({ "type": "public-key", "id": id }))
        .collect();
    json!({
        "challenge": challenge_b64,
        "rp": { "id": rp.id, "name": rp.name },
        "user": {
            "id": b64url_encode(user_id.as_bytes()),
            "name": user_name,
            "displayName": user_display,
        },
        "pubKeyCredParams": [
            { "type": "public-key", "alg": COSE_ALG_ES256 },
            { "type": "public-key", "alg": COSE_ALG_RS256 },
        ],
        "timeout": 60000,
        "attestation": "none",
        "excludeCredentials": exclude,
        "authenticatorSelection": {
            "residentKey": "preferred",
            "userVerification": "required",
        },
    })
}

/// Build the `PublicKeyCredentialRequestOptions` JSON for assertion.
pub fn assertion_options(
    rp: &RelyingParty,
    challenge_b64: &str,
    allow_credentials: &[String],
) -> Value {
    let allow: Vec<Value> = allow_credentials
        .iter()
        .map(|id| json!({ "type": "public-key", "id": id }))
        .collect();
    json!({
        "challenge": challenge_b64,
        "rpId": rp.id,
        "allowCredentials": allow,
        "userVerification": "required",
        "timeout": 60000,
    })
}

// ------------------------------------------------------ ceremony verification --

/// Verify a registration response and extract the new credential.
///
/// `response` is the parsed JSON the client produced from
/// `navigator.credentials.create()` (ArrayBuffers base64url-encoded).
/// `expected_challenge_b64` is the single-use challenge this ceremony issued.
pub fn verify_registration(
    rp: &RelyingParty,
    response: &Value,
    expected_challenge_b64: &str,
) -> Result<VerifiedRegistration> {
    let response_obj = response
        .get("response")
        .ok_or_else(|| validation("missing response object"))?;
    let attestation_object_b64 = response_obj
        .get("attestationObject")
        .and_then(Value::as_str)
        .ok_or_else(|| validation("missing attestationObject"))?;
    let client_data_json_b64 = response_obj
        .get("clientDataJSON")
        .and_then(Value::as_str)
        .ok_or_else(|| validation("missing clientDataJSON"))?;

    let client_data_json = b64url_decode(client_data_json_b64)?;
    let challenge_b64 = parse_client_data_challenge(&client_data_json, "webauthn.create", rp)?;
    if !crate::util::constant_time_eq(&challenge_b64, expected_challenge_b64) {
        return Err(validation("registration challenge mismatch"));
    }

    let attestation_object = b64url_decode(attestation_object_b64)?;
    let (attestation, _) = cbor_decode_prefix(&attestation_object)?;
    let fmt = attestation
        .get_text("fmt")
        .ok_or_else(|| validation("attestationObject missing fmt"))?
        .as_text()?;
    if fmt != "none" && fmt != "packed" {
        return Err(validation(format!(
            "unsupported attestation format {fmt:?}"
        )));
    }
    let auth_data_bytes = attestation
        .get_text("authData")
        .ok_or_else(|| validation("attestationObject missing authData"))?
        .as_bytes()?;

    let auth = parse_authenticator_data(auth_data_bytes, true)?;
    verify_rp_id_hash(&auth, rp)?;
    let attested = auth
        .attested
        .ok_or_else(|| validation("missing attested credential data"))?;

    // Parse the credential public key now so a member never stores a passkey
    // whose algorithm we cannot verify at assertion time.
    let (cose_key, _) = parse_cose_key(&attested.public_key)?;

    // For "packed" self-attestation (no x5c chain), verify the attestation
    // signature against the credential key itself. With an x5c chain we accept
    // without chain validation (no trust store is configured); possession is
    // proven at assertion time regardless.
    if fmt == "packed"
        && let Some(att_stmt) = attestation.get_text("attStmt")
        && att_stmt.get_text("x5c").is_none()
        && let (Some(sig), Some(alg)) = (
            att_stmt.get_text("sig").and_then(|v| v.as_bytes().ok()),
            att_stmt.get_text("alg").and_then(|v| v.as_i64().ok()),
        )
    {
        let expected_alg = match &cose_key {
            CoseKey::Es256 { .. } => COSE_ALG_ES256,
            CoseKey::Rs256 { .. } => COSE_ALG_RS256,
        };
        if alg == expected_alg {
            verify_assertion_signature(&cose_key, auth_data_bytes, &client_data_json, sig)?;
        }
    }

    let credential_id_b64 = response
        .get("id")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .unwrap_or_else(|| b64url_encode(&attested.credential_id));

    Ok(VerifiedRegistration {
        credential_id_b64,
        public_key_b64: b64url_encode(&attested.public_key),
        counter: auth.sign_count,
    })
}

/// Verify an assertion response against a stored credential.
///
/// `stored_public_key_b64` is the base64url COSE_Key saved at registration;
/// `stored_counter` is the last persisted signature counter (anti-replay).
pub fn verify_assertion(
    rp: &RelyingParty,
    response: &Value,
    stored_public_key_b64: &str,
    stored_counter: u32,
    expected_challenge_b64: &str,
) -> Result<VerifiedAssertion> {
    let response_obj = response
        .get("response")
        .ok_or_else(|| validation("missing response object"))?;
    let authenticator_data_b64 = response_obj
        .get("authenticatorData")
        .and_then(Value::as_str)
        .ok_or_else(|| validation("missing authenticatorData"))?;
    let client_data_json_b64 = response_obj
        .get("clientDataJSON")
        .and_then(Value::as_str)
        .ok_or_else(|| validation("missing clientDataJSON"))?;
    let signature_b64 = response_obj
        .get("signature")
        .and_then(Value::as_str)
        .ok_or_else(|| validation("missing signature"))?;

    let client_data_json = b64url_decode(client_data_json_b64)?;
    let challenge_b64 = parse_client_data_challenge(&client_data_json, "webauthn.get", rp)?;
    if !crate::util::constant_time_eq(&challenge_b64, expected_challenge_b64) {
        return Err(validation("assertion challenge mismatch"));
    }

    let authenticator_data = b64url_decode(authenticator_data_b64)?;
    let auth = parse_authenticator_data(&authenticator_data, false)?;
    verify_rp_id_hash(&auth, rp)?;

    let signature = b64url_decode(signature_b64)?;
    let public_key_bytes = b64url_decode(stored_public_key_b64)?;
    let (cose_key, _) = parse_cose_key(&public_key_bytes)?;
    verify_assertion_signature(
        &cose_key,
        &authenticator_data,
        &client_data_json,
        &signature,
    )?;

    // Anti-replay: the counter must strictly increase unless the authenticator
    // does not implement counters (both zero).
    let new_counter = auth.sign_count;
    if (new_counter != 0 || stored_counter != 0) && new_counter <= stored_counter {
        return Err(validation(
            "signature counter did not increase (possible cloned authenticator)",
        ));
    }

    let credential_id_b64 = response
        .get("id")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .unwrap_or_default();

    Ok(VerifiedAssertion {
        credential_id_b64,
        new_counter,
    })
}

/// The algorithm a stored COSE public key uses, for client hints.
pub fn credential_algorithm(public_key_b64: &str) -> Result<i64> {
    let bytes = b64url_decode(public_key_b64)?;
    let (key, _) = parse_cose_key(&bytes)?;
    Ok(match key {
        CoseKey::Es256 { .. } => COSE_ALG_ES256,
        CoseKey::Rs256 { .. } => COSE_ALG_RS256,
    })
}

/// Extract the base64url challenge from a ceremony response's
/// `clientDataJSON` without validating it. The caller uses this to look up
/// and consume the single-use challenge, then passes it back into
/// [`verify_registration`] / [`verify_assertion`] as the expected value,
/// which re-checks it against the signed client data.
pub fn extract_client_challenge(response: &Value) -> Result<String> {
    let client_data_json_b64 = response
        .get("response")
        .and_then(|r| r.get("clientDataJSON"))
        .and_then(Value::as_str)
        .ok_or_else(|| validation("missing clientDataJSON"))?;
    let client_data_json = b64url_decode(client_data_json_b64)?;
    let value: Value = serde_json::from_slice(&client_data_json)
        .map_err(|_| validation("clientDataJSON is not valid JSON"))?;
    value
        .get("challenge")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| validation("clientDataJSON missing challenge"))
}

/// Extract the base64url credential id (`id` field) from a ceremony response.
pub fn extract_credential_id(response: &Value) -> Result<String> {
    response
        .get("id")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| validation("missing credential id"))
}

#[cfg(test)]
mod tests;
