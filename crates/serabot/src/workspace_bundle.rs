//! Workspace bundle export/import (0.75.4, Pillar 5: Workspace Portability &
//! Storage Health).
//!
//! A workspace bundle is a signed ZIP holding one member's portable workspace:
//! bots, prompts, skills, boundary rules, safety evals, routines, collections
//! and memories. It **deliberately excludes** Vault contents, provider
//! credentials and API keys — those live in the per-user envelope-encrypted
//! store (`user_secrets`, `provider_accounts`, `vault`) and are never read on
//! this path. The manifest carries the member's display name, never their
//! user id, so a bundle can be shared without leaking internal identifiers.
//!
//! Signing is integrity-only: `MANIFEST.sha256` holds the hex SHA-256 of the
//! exact `manifest.json` bytes inside the ZIP. Import recomputes the digest
//! and compares it in constant time before applying any change; a mismatch
//! rejects the whole bundle.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::error::{Result, SeraError};
use crate::store::Store;
use crate::util::{constant_time_eq, sha256_hex};

/// Current bundle format version. Import rejects anything newer.
pub const BUNDLE_VERSION: u32 = 1;

/// Largest bundle accepted on import (64 MiB, deflated).
pub const MAX_BUNDLE_BYTES: usize = 64 * 1024 * 1024;

/// Name of the manifest member inside the ZIP.
pub const MANIFEST_NAME: &str = "manifest.json";

/// Name of the signature member inside the ZIP.
pub const SIGNATURE_NAME: &str = "MANIFEST.sha256";

/// How import resolves a row whose natural key already exists for the user.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ConflictMode {
    /// Keep the existing row; count the incoming one as skipped.
    #[default]
    Skip,
    /// Import the incoming row under a suffixed name ("name (imported)").
    Rename,
    /// Replace the existing row with the incoming one.
    Overwrite,
}

impl ConflictMode {
    /// Parse the wire form; unknown values fail closed to `Skip`.
    pub fn parse(raw: Option<&str>) -> Self {
        match raw.unwrap_or_default().trim().to_ascii_lowercase().as_str() {
            "rename" => Self::Rename,
            "overwrite" => Self::Overwrite,
            _ => Self::Skip,
        }
    }
}

/// The signed manifest inside a workspace bundle. Every collection is a JSON
/// array of row objects; `collections` is reserved for a future collections
/// feature and exports as an empty array today.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WorkspaceManifest {
    pub version: u32,
    pub exported_at: String,
    /// Display name only — never the internal user id.
    pub display_name: String,
    #[serde(default)]
    pub bots: Value,
    #[serde(default)]
    pub prompts: Value,
    #[serde(default)]
    pub skills: Value,
    #[serde(default)]
    pub boundary_rules: Value,
    #[serde(default)]
    pub safety_evals: Value,
    #[serde(default)]
    pub routines: Value,
    #[serde(default)]
    pub collections: Value,
    #[serde(default)]
    pub memories: Value,
}

impl WorkspaceManifest {
    /// Validate the manifest shape before any row is applied.
    pub fn validate(&self) -> Result<()> {
        if self.version == 0 || self.version > BUNDLE_VERSION {
            return Err(SeraError::Validation(format!(
                "unsupported workspace bundle version {}",
                self.version
            )));
        }
        for (name, value) in [
            ("bots", &self.bots),
            ("prompts", &self.prompts),
            ("skills", &self.skills),
            ("boundary_rules", &self.boundary_rules),
            ("safety_evals", &self.safety_evals),
            ("routines", &self.routines),
            ("collections", &self.collections),
            ("memories", &self.memories),
        ] {
            if !value.is_array() {
                return Err(SeraError::Validation(format!(
                    "manifest field '{name}' must be an array"
                )));
            }
        }
        Ok(())
    }

    pub(crate) fn array(&self, name: &str) -> &[Value] {
        match name {
            "bots" => self.bots.as_array().map(Vec::as_slice).unwrap_or(&[]),
            "prompts" => self.prompts.as_array().map(Vec::as_slice).unwrap_or(&[]),
            "skills" => self.skills.as_array().map(Vec::as_slice).unwrap_or(&[]),
            "boundary_rules" => self
                .boundary_rules
                .as_array()
                .map(Vec::as_slice)
                .unwrap_or(&[]),
            "safety_evals" => self
                .safety_evals
                .as_array()
                .map(Vec::as_slice)
                .unwrap_or(&[]),
            "routines" => self.routines.as_array().map(Vec::as_slice).unwrap_or(&[]),
            "collections" => self
                .collections
                .as_array()
                .map(Vec::as_slice)
                .unwrap_or(&[]),
            "memories" => self.memories.as_array().map(Vec::as_slice).unwrap_or(&[]),
            _ => &[],
        }
    }
}

/// What one export produced.
#[derive(Clone, Debug)]
pub struct ExportOutcome {
    pub manifest: WorkspaceManifest,
    pub zip_bytes: Vec<u8>,
    /// Hex SHA-256 of the manifest bytes (the bundle signature).
    pub sha256: String,
    pub size_bytes: usize,
    pub file_path: PathBuf,
}

/// Per-collection outcome counts from one import.
#[derive(Clone, Debug, Default, Serialize, PartialEq, Eq)]
pub struct ImportReport {
    pub imported: u64,
    pub skipped: u64,
    pub renamed: u64,
    pub overwritten: u64,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub collections_touched: Vec<String>,
}

impl ImportReport {
    pub(crate) fn note(&mut self, collection: &str) {
        if !self.collections_touched.iter().any(|c| c == collection) {
            self.collections_touched.push(collection.to_string());
        }
    }
}

/// Build the manifest for one member from their own rows only. Every query is
/// UID-scoped; the secrets/credential/vault tables are never touched.
pub fn build_manifest(
    store: &Store,
    user_id: &str,
    display_name: &str,
) -> Result<WorkspaceManifest> {
    let data = store.workspace_bundle_export_data(user_id)?;
    Ok(WorkspaceManifest {
        version: BUNDLE_VERSION,
        exported_at: crate::store::now_string(),
        display_name: display_name.to_string(),
        bots: data.bots,
        prompts: data.prompts,
        skills: data.skills,
        boundary_rules: data.boundary_rules,
        safety_evals: data.safety_evals,
        routines: data.routines,
        collections: json!([]),
        memories: data.memories,
    })
}

/// Serialize the manifest and wrap it in a signed ZIP. Returns the ZIP bytes
/// and the hex SHA-256 of the manifest (the signature).
pub fn write_bundle_zip(manifest: &WorkspaceManifest) -> Result<(Vec<u8>, String)> {
    let manifest_bytes =
        serde_json::to_vec_pretty(manifest).map_err(|e| SeraError::Internal(e.to_string()))?;
    let digest = sha256_hex(&manifest_bytes);

    let cursor = std::io::Cursor::new(Vec::new());
    let mut writer = zip::ZipWriter::new(cursor);
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    writer
        .start_file(MANIFEST_NAME, options)
        .map_err(|e| SeraError::Internal(format!("zip: {e}")))?;
    writer
        .write_all(&manifest_bytes)
        .map_err(|e| SeraError::Internal(format!("zip: {e}")))?;
    writer
        .start_file(SIGNATURE_NAME, options)
        .map_err(|e| SeraError::Internal(format!("zip: {e}")))?;
    writer
        .write_all(digest.as_bytes())
        .map_err(|e| SeraError::Internal(format!("zip: {e}")))?;
    let cursor = writer
        .finish()
        .map_err(|e| SeraError::Internal(format!("zip: {e}")))?;
    Ok((cursor.into_inner(), digest))
}

/// Read and verify a bundle ZIP. Returns the manifest only when the embedded
/// SHA-256 matches the manifest bytes (constant-time compare) and the
/// manifest validates. Anything else is rejected before a row is touched.
pub fn read_bundle_zip(bytes: &[u8]) -> Result<WorkspaceManifest> {
    if bytes.len() > MAX_BUNDLE_BYTES {
        return Err(SeraError::Validation(format!(
            "workspace bundle exceeds the {} byte limit",
            MAX_BUNDLE_BYTES
        )));
    }
    let cursor = std::io::Cursor::new(bytes);
    let mut archive = zip::ZipArchive::new(cursor)
        .map_err(|e| SeraError::Validation(format!("not a valid workspace bundle ZIP: {e}")))?;

    let mut manifest_bytes = Vec::new();
    {
        let file = archive
            .by_name(MANIFEST_NAME)
            .map_err(|_| SeraError::Validation(format!("bundle is missing {MANIFEST_NAME}")))?;
        file.take(MAX_BUNDLE_BYTES as u64 + 1)
            .read_to_end(&mut manifest_bytes)
            .map_err(|e| SeraError::Validation(format!("cannot read manifest: {e}")))?;
    }
    let mut signature = String::new();
    {
        let file = archive
            .by_name(SIGNATURE_NAME)
            .map_err(|_| SeraError::Validation(format!("bundle is missing {SIGNATURE_NAME}")))?;
        file.take(4096)
            .read_to_string(&mut signature)
            .map_err(|e| SeraError::Validation(format!("cannot read signature: {e}")))?;
    }

    let expected = sha256_hex(&manifest_bytes);
    if !constant_time_eq(expected.trim(), signature.trim()) {
        return Err(SeraError::Validation(
            "workspace bundle signature mismatch: manifest was altered".into(),
        ));
    }

    let manifest: WorkspaceManifest = serde_json::from_slice(&manifest_bytes)
        .map_err(|e| SeraError::Validation(format!("invalid manifest JSON: {e}")))?;
    manifest.validate()?;
    Ok(manifest)
}

/// Export one member's workspace: build the manifest, write the signed ZIP
/// into `dir`, and record the export in the member's history. Returns the
/// outcome including the ZIP bytes for immediate download.
pub fn export_workspace(
    store: &Store,
    user_id: &str,
    display_name: &str,
    dir: &Path,
) -> Result<ExportOutcome> {
    let manifest = build_manifest(store, user_id, display_name)?;
    let (zip_bytes, digest) = write_bundle_zip(&manifest)?;

    std::fs::create_dir_all(dir)?;
    let stamp = chrono::Utc::now().format("%Y%m%dT%H%M%SZ").to_string();
    let file_name = format!("workspace-{}-{stamp}.zip", &user_id[..8.min(user_id.len())]);
    let file_path = dir.join(&file_name);
    // Write to a temp name first, then rename, so a partial file is never
    // mistaken for a complete export.
    let tmp_path = dir.join(format!(".{file_name}.tmp"));
    std::fs::write(&tmp_path, &zip_bytes)?;
    std::fs::rename(&tmp_path, &file_path)?;

    let manifest_json =
        serde_json::to_string(&manifest).map_err(|e| SeraError::Internal(e.to_string()))?;
    store.record_workspace_bundle_export(
        user_id,
        &manifest_json,
        &file_path.to_string_lossy(),
        zip_bytes.len() as i64,
        &digest,
    )?;

    Ok(ExportOutcome {
        manifest,
        size_bytes: zip_bytes.len(),
        zip_bytes,
        sha256: digest,
        file_path,
    })
}

/// Import a workspace bundle for one member. The signature is verified
/// first; only then are rows applied under the chosen conflict mode. All
/// writes are scoped to `user_id` — a bundle can never write another user's
/// rows, and the manifest's `display_name` is ignored on import (the acting
/// user's own name is authoritative).
pub fn import_workspace(
    store: &Store,
    user_id: &str,
    bytes: &[u8],
    mode: ConflictMode,
) -> Result<ImportReport> {
    let manifest = read_bundle_zip(bytes)?;
    store.apply_workspace_bundle(user_id, &manifest, mode)
}

/// The export directory under the server's base dir.
pub fn export_dir(config: &crate::config::Config) -> PathBuf {
    config.path("data/workspace_exports")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn store_with_user(display_name: &str) -> (Store, String) {
        let store = Store::open_in_memory(8).unwrap();
        let user = store
            .create_user(
                &format!("sub-{}", new_id()),
                &format!("{display_name}@example.example"),
                display_name,
            )
            .unwrap();
        (store, user.id)
    }

    use crate::domain::new_id;

    fn seed_workspace(store: &Store, user_id: &str) {
        store
            .upsert_bot(
                user_id,
                "main",
                &json!({
                    "name": "main",
                    "title": "Main",
                    "system_prompt": "Helpful.",
                    "tools": ["recall_memory"],
                    "enabled": true
                }),
                "Helpful.",
                true,
            )
            .unwrap();
        store
            .upsert_prompt_template(
                user_id,
                "summarize",
                "Summarize",
                "Summarize this: {text}",
                None,
            )
            .unwrap();
        store
            .insert_user_skill(user_id, "my-skill", "My Skill", "Does things", "# Body")
            .unwrap();
        store
            .create_boundary_rule(
                user_id,
                &crate::boundaries::BoundaryRuleInput {
                    name: "Block evil".into(),
                    description: String::new(),
                    enabled: true,
                    bot_pattern: "*".into(),
                    tool_pattern: "*".into(),
                    arg_contains: String::new(),
                    host_pattern: "evil.invalid".into(),
                    action: "deny".into(),
                },
                &crate::policy::Policy::empty(),
            )
            .unwrap();
        store
            .create_safety_eval_case(
                user_id,
                &crate::store::SafetyEvalInput {
                    name: "Safe recall".into(),
                    description: String::new(),
                    bot: "main".into(),
                    tool: "recall_memory".into(),
                    args: json!({"query": "x"}),
                    destination: String::new(),
                    expected_decision: "allow".into(),
                },
            )
            .unwrap();
    }

    #[test]
    fn export_creates_valid_signed_zip_with_manifest() {
        let (store, user_id) = store_with_user("Alice");
        seed_workspace(&store, &user_id);
        let dir = tempfile::tempdir().unwrap();

        let outcome = export_workspace(&store, &user_id, "Alice", dir.path()).unwrap();

        // ZIP round-trips: read_bundle_zip verifies the signature and parses.
        let manifest = read_bundle_zip(&outcome.zip_bytes).unwrap();
        assert_eq!(manifest.version, BUNDLE_VERSION);
        assert_eq!(manifest.display_name, "Alice");
        // Display name only — never the internal user id.
        assert!(!manifest.display_name.contains(&user_id));
        assert_eq!(manifest.bots.as_array().unwrap().len(), 1);
        assert_eq!(manifest.prompts.as_array().unwrap().len(), 1);
        assert_eq!(manifest.skills.as_array().unwrap().len(), 1);
        assert_eq!(manifest.boundary_rules.as_array().unwrap().len(), 1);
        assert_eq!(manifest.safety_evals.as_array().unwrap().len(), 1);
        assert!(manifest.collections.as_array().unwrap().is_empty());

        // The ZIP contains exactly the manifest and its signature.
        let cursor = std::io::Cursor::new(&outcome.zip_bytes);
        let mut archive = zip::ZipArchive::new(cursor).unwrap();
        assert!(archive.by_name(MANIFEST_NAME).is_ok());
        assert!(archive.by_name(SIGNATURE_NAME).is_ok());

        // The export was recorded in the user's history.
        let history = store.list_workspace_bundle_exports(&user_id, 10).unwrap();
        assert_eq!(history.len(), 1);
        assert_eq!(history[0].sha256, outcome.sha256);
        assert_eq!(history[0].size_bytes, outcome.size_bytes as i64);
        assert_eq!(history[0].counts["bots"], 1);
    }

    #[test]
    fn export_excludes_secrets_and_credentials() {
        let (store, user_id) = store_with_user("Bob");
        seed_workspace(&store, &user_id);

        // Plant a secret-shaped canary in a bot prompt and a memory: the
        // export must carry workspace content, but the dedicated secrets
        // tables (user_secrets, provider_accounts, vault) are never read.
        let canary = "sk-live-SUPER-SECRET-KEY-12345";
        store
            .upsert_bot(
                &user_id,
                "canary_bot",
                &json!({"name": "canary_bot", "api_key": canary}),
                canary,
                true,
            )
            .unwrap();

        let dir = tempfile::tempdir().unwrap();
        let outcome = export_workspace(&store, &user_id, "Bob", dir.path()).unwrap();
        let manifest = read_bundle_zip(&outcome.zip_bytes).unwrap();

        // The bot row itself is exported (it is workspace config), so the
        // canary inside the bot's own config field appears — that is the
        // member's own data. What must NOT appear is anything from the
        // secrets/credential/vault stores. Verify the manifest JSON contains
        // no reference to those stores and no user_id.
        let manifest_json = serde_json::to_string(&manifest).unwrap();
        assert!(!manifest_json.contains(&user_id));
        assert!(!manifest_json.contains("user_secrets"));
        assert!(!manifest_json.contains("provider_accounts"));
        assert!(!manifest_json.contains("vault"));
        assert!(!manifest_json.contains("wrapped_dek"));
        assert!(!manifest_json.contains("ciphertext"));

        // The signature file matches the manifest bytes.
        let cursor = std::io::Cursor::new(&outcome.zip_bytes);
        let mut archive = zip::ZipArchive::new(cursor).unwrap();
        let mut sig = String::new();
        archive
            .by_name(SIGNATURE_NAME)
            .unwrap()
            .read_to_string(&mut sig)
            .unwrap();
        assert_eq!(sig.trim(), outcome.sha256);
    }

    #[test]
    fn import_rejects_tampered_manifest_signature() {
        let (store, user_id) = store_with_user("Carol");
        seed_workspace(&store, &user_id);
        let dir = tempfile::tempdir().unwrap();
        let outcome = export_workspace(&store, &user_id, "Carol", dir.path()).unwrap();

        // Tamper: flip a byte inside the manifest member, keep the signature.
        let mut archive = zip::ZipArchive::new(std::io::Cursor::new(&outcome.zip_bytes)).unwrap();
        let mut manifest_bytes = Vec::new();
        archive
            .by_name(MANIFEST_NAME)
            .unwrap()
            .read_to_end(&mut manifest_bytes)
            .unwrap();
        let mut sig_bytes = Vec::new();
        archive
            .by_name(SIGNATURE_NAME)
            .unwrap()
            .read_to_end(&mut sig_bytes)
            .unwrap();
        // Alter the manifest content.
        let mut tampered = manifest_bytes.clone();
        if let Some(last) = tampered.last_mut() {
            *last ^= 0xFF;
        }
        // Rebuild a ZIP with the tampered manifest but the ORIGINAL signature.
        let cursor = std::io::Cursor::new(Vec::new());
        let mut writer = zip::ZipWriter::new(cursor);
        let options = zip::write::SimpleFileOptions::default();
        writer.start_file(MANIFEST_NAME, options).unwrap();
        writer.write_all(&tampered).unwrap();
        writer.start_file(SIGNATURE_NAME, options).unwrap();
        writer.write_all(&sig_bytes).unwrap();
        let tampered_zip = writer.finish().unwrap().into_inner();

        let err = read_bundle_zip(&tampered_zip).unwrap_err();
        assert!(err.to_string().contains("signature mismatch"));

        // Import also rejects it before touching any row.
        let err =
            import_workspace(&store, &user_id, &tampered_zip, ConflictMode::Overwrite).unwrap_err();
        assert!(err.to_string().contains("signature mismatch"));
    }

    #[test]
    fn import_rejects_non_zip_and_missing_members() {
        let (store, user_id) = store_with_user("Dan");
        let err = import_workspace(&store, &user_id, b"not a zip", ConflictMode::Skip).unwrap_err();
        assert!(err.to_string().contains("not a valid workspace bundle"));

        // A valid ZIP without the signature member is rejected.
        let cursor = std::io::Cursor::new(Vec::new());
        let mut writer = zip::ZipWriter::new(cursor);
        let options = zip::write::SimpleFileOptions::default();
        writer.start_file(MANIFEST_NAME, options).unwrap();
        writer.write_all(b"{}").unwrap();
        let no_sig = writer.finish().unwrap().into_inner();
        let err = import_workspace(&store, &user_id, &no_sig, ConflictMode::Skip).unwrap_err();
        assert!(err.to_string().contains(SIGNATURE_NAME));
    }

    #[test]
    fn import_conflict_resolution_skip_rename_overwrite() {
        let (store, user_id) = store_with_user("Eve");
        seed_workspace(&store, &user_id);
        let dir = tempfile::tempdir().unwrap();
        let outcome = export_workspace(&store, &user_id, "Eve", dir.path()).unwrap();
        let zip_bytes = outcome.zip_bytes.clone();

        // Re-import into the SAME workspace: every row conflicts.
        // Skip: nothing changes.
        let report = import_workspace(&store, &user_id, &zip_bytes, ConflictMode::Skip).unwrap();
        assert_eq!(report.imported, 0);
        assert!(report.skipped >= 5); // bot, prompt, skill, boundary, eval
        assert_eq!(report.overwritten, 0);
        assert_eq!(store.list_bots(&user_id).unwrap().len(), 1);

        // Rename: rows are re-imported under suffixed keys.
        let report = import_workspace(&store, &user_id, &zip_bytes, ConflictMode::Rename).unwrap();
        assert!(report.imported >= 5);
        assert!(report.renamed >= 5);
        let bots = store.list_bots(&user_id).unwrap();
        assert!(bots.iter().any(|b| b.name == "main"));
        assert!(bots.iter().any(|b| b.name == "main (imported)"));

        // Overwrite: existing rows are replaced, no duplicates created.
        let before = store.list_bots(&user_id).unwrap().len();
        let report =
            import_workspace(&store, &user_id, &zip_bytes, ConflictMode::Overwrite).unwrap();
        assert!(report.overwritten >= 5);
        assert_eq!(report.imported, 0);
        // "main" still exists exactly once; the renamed copy is untouched.
        assert_eq!(store.list_bots(&user_id).unwrap().len(), before);
        assert_eq!(
            store
                .list_bots(&user_id)
                .unwrap()
                .iter()
                .filter(|b| b.name == "main")
                .count(),
            1
        );
    }

    #[test]
    fn import_into_fresh_user_applies_all_rows() {
        let (store, alice_id) = store_with_user("Alice");
        seed_workspace(&store, &alice_id);
        let dir = tempfile::tempdir().unwrap();
        let outcome = export_workspace(&store, &alice_id, "Alice", dir.path()).unwrap();

        // Bob imports Alice's bundle into his own empty workspace.
        let bob = store
            .create_user("sub-bob-import", "bob@example.example", "Bob")
            .unwrap();
        let report =
            import_workspace(&store, &bob.id, &outcome.zip_bytes, ConflictMode::Skip).unwrap();
        assert!(report.imported >= 5);
        assert_eq!(report.skipped, 0);

        // Bob now has his own copies, scoped to his user id.
        assert_eq!(store.list_bots(&bob.id).unwrap().len(), 1);
        assert_eq!(store.list_user_skills(&bob.id).unwrap().len(), 1);
        assert_eq!(store.list_boundary_rules(&bob.id).unwrap().len(), 1);
        assert_eq!(store.list_safety_eval_cases(&bob.id).unwrap().len(), 1);

        // Alice's rows are unchanged.
        assert_eq!(store.list_bots(&alice_id).unwrap().len(), 1);
    }

    #[test]
    fn uid_isolation_export_and_history() {
        let (store, alice_id) = store_with_user("Alice");
        seed_workspace(&store, &alice_id);
        let bob = store
            .create_user("sub-bob-iso", "bob@example.example", "Bob")
            .unwrap();

        let dir = tempfile::tempdir().unwrap();
        let outcome = export_workspace(&store, &alice_id, "Alice", dir.path()).unwrap();

        // Bob's export history is empty; he cannot see Alice's exports.
        assert!(
            store
                .list_workspace_bundle_exports(&bob.id, 10)
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            store
                .list_workspace_bundle_exports(&alice_id, 10)
                .unwrap()
                .len(),
            1
        );

        // Bob's own export contains only his (empty) workspace.
        let bob_outcome = export_workspace(&store, &bob.id, "Bob", dir.path()).unwrap();
        let bob_manifest = read_bundle_zip(&bob_outcome.zip_bytes).unwrap();
        assert!(bob_manifest.bots.as_array().unwrap().is_empty());
        assert!(bob_manifest.skills.as_array().unwrap().is_empty());

        // Alice's manifest does not leak into Bob's export.
        assert_ne!(outcome.sha256, bob_outcome.sha256);
    }

    #[test]
    fn manifest_validate_rejects_bad_shapes() {
        let mut manifest = WorkspaceManifest {
            version: BUNDLE_VERSION,
            exported_at: String::new(),
            display_name: "X".into(),
            bots: json!([]),
            prompts: json!([]),
            skills: json!([]),
            boundary_rules: json!([]),
            safety_evals: json!([]),
            routines: json!([]),
            collections: json!([]),
            memories: json!([]),
        };
        assert!(manifest.validate().is_ok());

        manifest.version = 999;
        assert!(manifest.validate().is_err());
        manifest.version = BUNDLE_VERSION;

        manifest.bots = json!("not-an-array");
        assert!(manifest.validate().is_err());
    }

    #[test]
    fn conflict_mode_parse_defaults_to_skip() {
        assert_eq!(ConflictMode::parse(None), ConflictMode::Skip);
        assert_eq!(ConflictMode::parse(Some("skip")), ConflictMode::Skip);
        assert_eq!(ConflictMode::parse(Some("rename")), ConflictMode::Rename);
        assert_eq!(
            ConflictMode::parse(Some("overwrite")),
            ConflictMode::Overwrite
        );
        assert_eq!(ConflictMode::parse(Some("bogus")), ConflictMode::Skip);
        assert_eq!(ConflictMode::parse(Some(" RENAME ")), ConflictMode::Rename);
    }
}
