//! Governance profile persistence (0.75.6, Pillar 3): UID-scoped CRUD over
//! the `governance_profiles` table (migration 0066).
//!
//! Like the rest of the store, every method takes the acting `user_id` first
//! and filters on it. The stored `profile_toml` is the portable document
//! produced by [`crate::governance_profile::to_toml`]; it is validated by
//! [`crate::governance_profile::from_toml`] before it is written here.

use rusqlite::{OptionalExtension, params};
use serde::Serialize;

use crate::domain::new_id;
use crate::error::{Result, SeraError};
use crate::governance_profile::MAX_PROFILES_PER_USER;
use crate::store::{Store, now_string};

/// One saved governance profile row, as the API and consoles see it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct GovernanceProfileRow {
    pub id: String,
    #[serde(skip)]
    pub user_id: String,
    pub name: String,
    pub description: String,
    /// The portable TOML document.
    pub profile_toml: String,
    pub created_at: String,
    pub updated_at: String,
}

fn profile_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<GovernanceProfileRow> {
    Ok(GovernanceProfileRow {
        id: row.get(0)?,
        user_id: row.get(1)?,
        name: row.get(2)?,
        description: row.get(3)?,
        profile_toml: row.get(4)?,
        created_at: row.get(5)?,
        updated_at: row.get(6)?,
    })
}

const SELECT_COLS: &str = "id, user_id, name, description, profile_toml, created_at, updated_at";

fn check_name(name: &str) -> Result<String> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err(SeraError::Validation("profile name is required".into()));
    }
    if trimmed.chars().count() > 100 || trimmed.chars().any(char::is_control) {
        return Err(SeraError::Validation(
            "profile name must be at most 100 characters without control characters".into(),
        ));
    }
    Ok(trimmed.to_owned())
}

fn check_description(description: &str) -> Result<String> {
    let trimmed = description.trim();
    if trimmed.chars().count() > 300 {
        return Err(SeraError::Validation(
            "profile description must be at most 300 characters".into(),
        ));
    }
    Ok(trimmed.to_owned())
}

impl Store {
    /// List the acting user's saved governance profiles, newest first.
    pub fn list_governance_profiles(&self, user_id: &str) -> Result<Vec<GovernanceProfileRow>> {
        let connection = self.connection()?;
        let mut stmt = connection.prepare(&format!(
            "SELECT {SELECT_COLS} FROM governance_profiles
             WHERE user_id = ?1
             ORDER BY updated_at DESC, id DESC"
        ))?;
        let rows = stmt.query_map(params![user_id], profile_from_row)?;
        Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
    }

    /// One saved profile owned by `user_id`, or `None` when absent/foreign.
    pub fn get_governance_profile(
        &self,
        user_id: &str,
        id: &str,
    ) -> Result<Option<GovernanceProfileRow>> {
        let connection = self.connection()?;
        connection
            .query_row(
                &format!(
                    "SELECT {SELECT_COLS} FROM governance_profiles
                     WHERE id = ?1 AND user_id = ?2"
                ),
                params![id, user_id],
                profile_from_row,
            )
            .optional()
            .map_err(SeraError::from)
    }

    /// Save a new profile for the acting user. The TOML must already have
    /// passed `governance_profile::from_toml` validation.
    pub fn create_governance_profile(
        &self,
        user_id: &str,
        name: &str,
        description: &str,
        profile_toml: &str,
    ) -> Result<GovernanceProfileRow> {
        let name = check_name(name)?;
        let description = check_description(description)?;
        let connection = self.connection()?;
        let count: i64 = connection.query_row(
            "SELECT COUNT(*) FROM governance_profiles WHERE user_id = ?1",
            params![user_id],
            |row| row.get(0),
        )?;
        if count >= MAX_PROFILES_PER_USER {
            return Err(SeraError::Validation(format!(
                "at most {MAX_PROFILES_PER_USER} governance profiles allowed per member"
            )));
        }
        let id = new_id();
        let now = now_string();
        connection.execute(
            "INSERT INTO governance_profiles(
                id, user_id, name, description, profile_toml, created_at, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6)",
            params![id, user_id, name, description, profile_toml, now],
        )?;
        drop(connection);
        self.get_governance_profile(user_id, &id)?
            .ok_or_else(|| SeraError::Internal("inserted governance profile missing".into()))
    }

    /// Update a saved profile owned by the acting user. Returns `None` when
    /// the row does not exist or belongs to another user.
    pub fn update_governance_profile(
        &self,
        user_id: &str,
        id: &str,
        name: &str,
        description: &str,
        profile_toml: &str,
    ) -> Result<Option<GovernanceProfileRow>> {
        let name = check_name(name)?;
        let description = check_description(description)?;
        let now = now_string();
        let connection = self.connection()?;
        let changed = connection.execute(
            "UPDATE governance_profiles
             SET name = ?1, description = ?2, profile_toml = ?3, updated_at = ?4
             WHERE id = ?5 AND user_id = ?6",
            params![name, description, profile_toml, now, id, user_id],
        )?;
        if changed == 0 {
            return Ok(None);
        }
        drop(connection);
        self.get_governance_profile(user_id, id)
    }

    /// Delete a saved profile owned by the acting user. Returns `false` when
    /// the row does not exist or belongs to another user.
    pub fn delete_governance_profile(&self, user_id: &str, id: &str) -> Result<bool> {
        let connection = self.connection()?;
        let changed = connection.execute(
            "DELETE FROM governance_profiles WHERE id = ?1 AND user_id = ?2",
            params![id, user_id],
        )?;
        Ok(changed > 0)
    }
}
