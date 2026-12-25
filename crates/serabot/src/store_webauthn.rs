//! WebAuthn passkey persistence added in 0.75.6 (Pillar 5): registered
//! credentials and the short-lived, single-use ceremony challenges.
//!
//! Like the rest of the store, every method that touches a user's rows takes
//! the acting `user_id` first and filters on it. The public key is stored as
//! the base64url of the COSE_Key bytes exactly as the authenticator returned
//! them; the server never sees a private key. Challenges are deleted on read
//! (`consume_challenge`) so a ceremony value can never be replayed, and swept
//! once they pass `expires_at`.

use chrono::{DateTime, Utc};
use rusqlite::{OptionalExtension, params};
use serde::Serialize;

use crate::domain::new_id;
use crate::error::Result;
use crate::store::{Store, now_string, to_string};

/// Challenge kinds stored in `webauthn_challenges`.
pub const CHALLENGE_KIND_REGISTRATION: &str = "registration";
pub const CHALLENGE_KIND_ASSERTION: &str = "assertion";

/// One registered passkey. `public_key` and `user_id` are never serialized
/// into API responses; the public key is only read back server-side to verify
/// assertions.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct WebAuthnCredentialRow {
    pub id: String,
    #[serde(skip)]
    pub user_id: String,
    pub credential_id: String,
    #[serde(skip)]
    pub public_key: String,
    pub counter: u32,
    pub name: String,
    pub created_at: String,
    pub last_used_at: Option<String>,
}

const CREDENTIAL_COLUMNS: &str =
    "id, user_id, credential_id, public_key, counter, name, created_at, last_used_at";

fn credential_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<WebAuthnCredentialRow> {
    Ok(WebAuthnCredentialRow {
        id: row.get(0)?,
        user_id: row.get(1)?,
        credential_id: row.get(2)?,
        public_key: row.get(3)?,
        counter: row.get::<_, i64>(4)? as u32,
        name: row.get(5)?,
        created_at: row.get(6)?,
        last_used_at: row.get(7)?,
    })
}

/// A consumed challenge's payload, returned once and then deleted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConsumedChallenge {
    pub user_id: String,
    pub kind: String,
    pub approval_id: Option<String>,
}

impl Store {
    // --------------------------------------------------------- credentials --

    /// List the acting user's registered passkeys, newest first.
    pub fn list_webauthn_credentials(&self, user_id: &str) -> Result<Vec<WebAuthnCredentialRow>> {
        let connection = self.connection()?;
        let mut stmt = connection.prepare(&format!(
            "SELECT {CREDENTIAL_COLUMNS} FROM webauthn_credentials
             WHERE user_id = ?1 ORDER BY created_at DESC"
        ))?;
        let mut out = Vec::new();
        for row in stmt.query_map(params![user_id], credential_from_row)? {
            out.push(row?);
        }
        Ok(out)
    }

    /// True when the acting user has at least one registered passkey (the
    /// gateway uses this to decide whether step-up applies).
    pub fn has_webauthn_credentials(&self, user_id: &str) -> Result<bool> {
        let connection = self.connection()?;
        let count: i64 = connection.query_row(
            "SELECT COUNT(*) FROM webauthn_credentials WHERE user_id = ?1",
            params![user_id],
            |row| row.get(0),
        )?;
        Ok(count > 0)
    }

    /// Store a newly registered passkey. `counter` is the initial signature
    /// counter the authenticator reported during registration.
    pub fn save_webauthn_credential(
        &self,
        user_id: &str,
        credential_id: &str,
        public_key: &str,
        name: &str,
        counter: u32,
    ) -> Result<WebAuthnCredentialRow> {
        let id = new_id();
        let created_at = now_string();
        let name: String = name.chars().take(120).collect();
        let connection = self.connection()?;
        connection.execute(
            "INSERT INTO webauthn_credentials
                (id, user_id, credential_id, public_key, counter, name, created_at, last_used_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, NULL)",
            params![
                id,
                user_id,
                credential_id,
                public_key,
                i64::from(counter),
                name,
                created_at
            ],
        )?;
        Ok(WebAuthnCredentialRow {
            id,
            user_id: user_id.to_owned(),
            credential_id: credential_id.to_owned(),
            public_key: public_key.to_owned(),
            counter,
            name,
            created_at,
            last_used_at: None,
        })
    }

    /// Fetch one of the acting user's passkeys by its credential id; another
    /// user's credential is indistinguishable from a missing one.
    pub fn get_webauthn_credential(
        &self,
        user_id: &str,
        credential_id: &str,
    ) -> Result<WebAuthnCredentialRow> {
        let connection = self.connection()?;
        connection
            .query_row(
                &format!(
                    "SELECT {CREDENTIAL_COLUMNS} FROM webauthn_credentials
                     WHERE user_id = ?1 AND credential_id = ?2"
                ),
                params![user_id, credential_id],
                credential_from_row,
            )
            .optional()?
            .ok_or_else(|| {
                crate::error::SeraError::NotFound(format!("webauthn credential {credential_id}"))
            })
    }

    /// Persist a new signature counter and last-used timestamp after a
    /// successful assertion (anti-replay).
    pub fn update_credential_counter(
        &self,
        user_id: &str,
        credential_id: &str,
        counter: u32,
        last_used_at: DateTime<Utc>,
    ) -> Result<()> {
        let connection = self.connection()?;
        connection.execute(
            "UPDATE webauthn_credentials SET counter = ?3, last_used_at = ?4
             WHERE user_id = ?1 AND credential_id = ?2",
            params![
                user_id,
                credential_id,
                i64::from(counter),
                to_string(last_used_at)
            ],
        )?;
        Ok(())
    }

    /// Remove one of the acting user's passkeys by row id. Returns whether a
    /// row was actually deleted.
    pub fn delete_webauthn_credential(&self, user_id: &str, id: &str) -> Result<bool> {
        let connection = self.connection()?;
        let changed = connection.execute(
            "DELETE FROM webauthn_credentials WHERE user_id = ?1 AND id = ?2",
            params![user_id, id],
        )?;
        Ok(changed > 0)
    }

    // ---------------------------------------------------------- challenges --

    /// Store a fresh single-use challenge for a ceremony.
    pub fn save_challenge(
        &self,
        challenge: &str,
        user_id: &str,
        kind: &str,
        approval_id: Option<&str>,
        expires_at: DateTime<Utc>,
    ) -> Result<()> {
        let connection = self.connection()?;
        connection.execute(
            "INSERT OR REPLACE INTO webauthn_challenges
                (challenge, user_id, kind, approval_id, expires_at, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                challenge,
                user_id,
                kind,
                approval_id,
                to_string(expires_at),
                now_string()
            ],
        )?;
        Ok(())
    }

    /// Consume a challenge: delete it and return its payload, but only when it
    /// has not expired. The row is removed whether or not it is still valid,
    /// so a challenge can never be used twice. Timestamps share one RFC3339
    /// millisecond UTC format, so the expiry comparison is a string compare.
    pub fn consume_challenge(&self, challenge: &str) -> Result<Option<ConsumedChallenge>> {
        let mut connection = self.connection()?;
        let tx = connection.transaction()?;
        let found = tx
            .query_row(
                "SELECT user_id, kind, approval_id, expires_at FROM webauthn_challenges
                 WHERE challenge = ?1",
                params![challenge],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, Option<String>>(2)?,
                        row.get::<_, String>(3)?,
                    ))
                },
            )
            .optional()?;
        if found.is_some() {
            tx.execute(
                "DELETE FROM webauthn_challenges WHERE challenge = ?1",
                params![challenge],
            )?;
        }
        tx.commit()?;
        let Some((user_id, kind, approval_id, expires_at)) = found else {
            return Ok(None);
        };
        if expires_at <= now_string() {
            return Ok(None);
        }
        Ok(Some(ConsumedChallenge {
            user_id,
            kind,
            approval_id,
        }))
    }

    /// Delete every expired challenge. Returns how many rows were removed.
    pub fn cleanup_expired_challenges(&self) -> Result<usize> {
        let connection = self.connection()?;
        let changed = connection.execute(
            "DELETE FROM webauthn_challenges WHERE expires_at <= ?1",
            params![now_string()],
        )?;
        Ok(changed)
    }
}
