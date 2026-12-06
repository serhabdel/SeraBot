//! Per-user bot fleets, backed by the `bots` table.
//!
//! The repository's `bots/` + `prompts/` directories are **seed templates**
//! only: `config::load_bots` reads them once at startup, and
//! [`FleetRegistry::seed`] copies them into a user's rows the first time the
//! user needs a fleet (at account creation, or lazily on the first read).
//! After that the database is authoritative — enable/disable, prompt edits,
//! and scaffolds are scoped writes on the owner's rows.
//!
//! Every method takes the acting user's id. A fleet is loaded, validated, and
//! cached per user; the cache is invalidated by the API after a bot write.
//! Validation is the `orchestration::validate_bot_fleet` rule applied to that
//! user's rows: exactly one enabled orchestrator (named `main`), and every
//! delegate resolves inside the same user's fleet. A user with an invalid
//! fleet fails closed (their turns and the `live` flag error or report false)
//! without affecting any other user.
//!
//! The admin console overlay (`AdminOverlay.bot_configs`) is applied only
//! when the acting user is the bootstrap admin; it is never copied into the
//! seed templates, so members never inherit the admin's tool or skill
//! overrides.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::{Arc, Mutex, RwLock};

use serde::{Deserialize, Serialize};
use tracing::warn;

use crate::config::{
    BotConfig, Config, ConfiguredBot, LoadedBot, apply_bot_config_override, rename_legacy_tools,
};
use crate::error::{Result, SeraError};
use crate::orchestration::{BotFleetMember, safe_bot_label, validate_bot_fleet};
use crate::skills::SkillCatalog;
use crate::store::{Store, StoredBot};
use crate::util::sha256_hex;

/// A user's loaded fleet, keyed by bot id.
pub type Fleet = HashMap<String, LoadedBot>;

/// Digest of a prompt text. CRLF is stripped first, so a Windows checkout
/// hashes the same as the committed LF file.
fn prompt_digest(text: &str) -> String {
    sha256_hex(text.replace('\r', ""))
}

/// Prompt digests shipped before offering records existed (the 0.18
/// templates), by bot. A row without a record whose prompt is one of these is
/// an unedited shipped prompt and may be upgraded; any other text is the
/// owner's and is kept.
const SHIPPED_BEFORE_OFFERINGS: &[(&str, &str)] = &[
    (
        "main",
        "efd3545f42d1951f1a9565f85124ce2b23830fa809babf198138ac7dd92259b3",
    ),
    (
        "analyst",
        "8c6a7ff1dfaeecc9f8bd1f68ab13f62e06e0e79bbc1a8d3cf96c3916e80f5080",
    ),
    (
        "maker",
        "4380e832859c3b0c2c450128034c0fb5fd7ab68730a5d5e205e1164f5b6062a9",
    ),
    (
        "legal",
        "48cabdfe757d189aacfc5372f9f538b667157054591d7182c6c57921811505d4",
    ),
    (
        "watcher",
        "bf942e84859332c591d6dd26514f596e2cf31830580a4f4cb2b41b8f1bbe5506",
    ),
];

/// What the shipped template for one bot offered the last time it was seeded
/// for a user. Entries stay in the record after the owner removes them, so a
/// later upgrade only adds what is new since this offering.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct BotOffering {
    #[serde(default)]
    tools: BTreeSet<String>,
    #[serde(default)]
    skills: BTreeSet<String>,
    #[serde(default)]
    delegates: BTreeSet<String>,
    /// Prompt digest (see `prompt_digest`) of the text last offered.
    #[serde(default)]
    prompt_sha256: String,
    /// Set when the owner removed this bot. Only this flag keeps a template
    /// out of the fleet: a record with no row and no flag is a stale record
    /// and the bot is restored on the next upgrade.
    #[serde(default)]
    removed: bool,
}

/// The config a template writes into a user's row: the template with the
/// catalog-only marker cleared, since a stored row is an ordinary bot.
fn row_config(template: &LoadedBot) -> Result<serde_json::Value> {
    let mut config = template.config.clone();
    config.catalog_only = false;
    Ok(serde_json::to_value(&config)?)
}

impl BotOffering {
    fn of(template: &LoadedBot) -> Self {
        Self {
            tools: template.config.tools.iter().cloned().collect(),
            skills: template.config.skills.iter().cloned().collect(),
            delegates: template.config.delegates.iter().cloned().collect(),
            prompt_sha256: prompt_digest(&template.prompt),
            removed: false,
        }
    }
}

/// One user's offering records, by bot name. Stored in `kv` under the user id.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Offerings {
    #[serde(default)]
    bots: BTreeMap<String, BotOffering>,
}

/// Append the entries a template gained since its last offering. An entry the
/// baseline already covers is never added again, so a removal stays removed.
fn add_gained(current: &mut Vec<String>, template: &[String], baseline: &BTreeSet<String>) {
    for entry in template {
        if !baseline.contains(entry) && !current.contains(entry) {
            current.push(entry.clone());
        }
    }
}

/// Replace a user's bot rows with the shipped templates.
///
/// This is the explicit opt-in behind `serabot fleet reseed`: the database is
/// authoritative after seeding, so a binary upgrade never rewrites a fleet on
/// its own. Every existing row for the user is dropped first, which means
/// prompt edits, tool allowlists, and scaffolded bots are lost — the command
/// prints the plan before writing and supports `--dry-run`.
///
/// Returns the number of templates written.
pub fn reseed_user(store: &Store, user_id: &str, templates: &[LoadedBot]) -> Result<usize> {
    for row in store.list_bots(user_id)? {
        store.delete_bot(user_id, &row.name)?;
    }
    let mut offerings = Offerings::default();
    let mut written = 0;
    for template in templates.iter().filter(|t| !t.config.catalog_only) {
        written += 1;
        store.upsert_bot(
            user_id,
            &template.config.name,
            &row_config(template)?,
            &template.prompt,
            template.config.enabled,
        )?;
        offerings
            .bots
            .insert(template.config.name.clone(), BotOffering::of(template));
    }
    store.set_fleet_offerings(user_id, &serde_json::to_string(&offerings)?)?;
    Ok(written)
}

/// One shipped template as the owner sees it on "Meet your team".
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogEntry {
    pub name: String,
    pub title: Option<String>,
    pub description: Option<String>,
    pub role: String,
    /// Opt-in template: never inserted by seed or upgrade, only by install.
    pub catalog_only: bool,
    /// Whether the acting user has a row for this bot.
    pub installed: bool,
    /// Whether the user's row is enabled (false when not installed).
    pub enabled: bool,
}

/// The per-user fleet registry shared by the runtime, the skill tools, and
/// the delegation/team tools. Cheap to clone (`Arc` inside).
#[derive(Clone)]
pub struct FleetRegistry {
    config: Arc<Config>,
    store: Store,
    catalog: Arc<SkillCatalog>,
    templates: Arc<Vec<LoadedBot>>,
    admin_user_id: String,
    cache: Arc<RwLock<HashMap<String, Arc<Fleet>>>>,
    /// One lock per user, so concurrent seeds for one user run in turn.
    user_locks: Arc<Mutex<HashMap<String, Arc<Mutex<()>>>>>,
    /// Users whose upgrade already ran in this process.
    upgraded: Arc<Mutex<HashSet<String>>>,
}

impl FleetRegistry {
    /// Build the registry from the validated seed templates. Fails fast when
    /// the templates do not form a valid fleet or reference an unknown
    /// shipped skill: a broken template set must stop startup, not surface
    /// per user later.
    pub fn new(
        config: Arc<Config>,
        store: Store,
        templates: Vec<LoadedBot>,
        catalog: Arc<SkillCatalog>,
    ) -> Result<Self> {
        Self::validate_fleet(&templates)?;
        catalog.validate_bot_skills(&templates)?;
        let admin_user_id = store.admin_user_id()?;
        tracing::info!(
            count = templates.len(),
            bots = %templates
                .iter()
                .map(|template| template.config.name.as_str())
                .collect::<Vec<_>>()
                .join(","),
            "fleet templates loaded"
        );
        Ok(Self {
            config,
            store,
            catalog,
            templates: Arc::new(templates),
            admin_user_id,
            cache: Arc::new(RwLock::new(HashMap::new())),
            user_locks: Arc::new(Mutex::new(HashMap::new())),
            upgraded: Arc::new(Mutex::new(HashSet::new())),
        })
    }

    /// The repository templates this registry seeds from. Read-only.
    pub fn templates(&self) -> &[LoadedBot] {
        &self.templates
    }

    /// The shipped skill catalog (without any user's rows).
    pub fn catalog(&self) -> &SkillCatalog {
        &self.catalog
    }

    /// The fleet-structure rule, applied to a candidate set of rows. Public so
    /// the API can reject an enable/disable/delete that would leave the
    /// owner's fleet invalid before writing it.
    pub fn validate_fleet(bots: &[LoadedBot]) -> Result<()> {
        let members = bots
            .iter()
            .map(|bot| BotFleetMember {
                name: bot.config.name.clone(),
                enabled: bot.config.enabled,
                role: bot.config.role,
                delegates: bot.config.delegates.clone(),
            })
            .collect::<Vec<_>>();
        validate_bot_fleet(&members)
    }

    /// Bring the user's fleet up to the shipped templates. Idempotent; returns
    /// the number of bot rows inserted.
    ///
    /// The work runs once per user per process: the first call holds that
    /// user's lock and upgrades, and later calls return at once until
    /// [`Self::invalidate`] clears the mark. Per template, against the user's
    /// offering record:
    /// - no row, not marked removed: insert it, so every shipped bot reaches
    ///   every user, except a catalog-only template (`catalog_only`), which is
    ///   inserted only once the user has installed it and a record tracks it.
    ///   A bot the owner removed (the record's `removed` flag, set
    ///   by [`Self::mark_removed`]) stays gone until re-added.
    /// - a row: add the tools, skills, and delegates the template gained since
    ///   the baseline, never re-adding one the owner removed. Replace the
    ///   prompt only while the row still holds a shipped text (the recorded
    ///   digest, an empty prompt, or a pre-record 0.18 text); an owner's edit
    ///   is kept.
    ///
    /// Nothing is ever deleted, and the record is written only when it
    /// changes. Empty prompts left by migration 0010 are repaired here too,
    /// since SQL cannot read the prompt files. An unreadable record is logged
    /// and replaced by defaults; a row whose config cannot be parsed is logged
    /// and skipped. Neither fails the fleet.
    pub fn seed(&self, user_id: &str) -> Result<usize> {
        let user_lock = self.user_lock(user_id);
        let _guard = user_lock.lock().unwrap_or_else(|error| error.into_inner());
        let done = self
            .upgraded
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .contains(user_id);
        if done {
            return Ok(0);
        }
        let inserted = self.upgrade(user_id)?;
        self.upgraded
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .insert(user_id.to_owned());
        Ok(inserted)
    }

    fn user_lock(&self, user_id: &str) -> Arc<Mutex<()>> {
        self.user_locks
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .entry(user_id.to_owned())
            .or_default()
            .clone()
    }

    /// The user's offering record. An unreadable one is logged and read as
    /// empty, so the next write replaces it with valid JSON.
    fn offerings(&self, user_id: &str) -> Result<Offerings> {
        Ok(match self.store.fleet_offerings(user_id)? {
            Some(raw) => serde_json::from_str(&raw).unwrap_or_else(|error| {
                warn!(%error, "fleet offering record is unreadable; using defaults");
                Offerings::default()
            }),
            None => Offerings::default(),
        })
    }

    fn upgrade(&self, user_id: &str) -> Result<usize> {
        let rows = self.store.list_bots(user_id)?;
        let mut offerings = self.offerings(user_id)?;
        let original = offerings.clone();
        let mut inserted = 0;
        let mut rows_changed = false;
        for template in self.templates.iter() {
            let name = template.config.name.as_str();
            let record = offerings.bots.get(name).cloned();
            let Some(row) = rows.iter().find(|row| row.name == name) else {
                // Only an explicit owner removal keeps a template out; a
                // record without the flag is stale (row never written or lost)
                // and the template is restored. A catalog-only template is
                // restored only when the user's record already tracks it (they
                // installed it before); with no record it waits for an install.
                let wanted = if template.config.catalog_only {
                    record.as_ref().is_some_and(|record| !record.removed)
                } else {
                    !record.is_some_and(|record| record.removed)
                };
                if wanted {
                    self.store.upsert_bot(
                        user_id,
                        name,
                        &row_config(template)?,
                        &template.prompt,
                        template.config.enabled,
                    )?;
                    offerings
                        .bots
                        .insert(name.to_owned(), BotOffering::of(template));
                    inserted += 1;
                }
                continue;
            };
            let mut config: BotConfig = match serde_json::from_value(row.config.clone()) {
                Ok(config) => config,
                Err(error) => {
                    warn!(bot = name, %error, "bot has an invalid stored config; not upgrading it");
                    continue;
                }
            };
            // Without a record the row itself is the baseline, so nothing it
            // already holds is treated as new. The cost: a tool, skill, or
            // delegate the owner removed before the first upgrade may be added
            // back once; after this run the record keeps it removed.
            let baseline = record.unwrap_or_else(|| BotOffering {
                tools: config.tools.iter().cloned().collect(),
                skills: config.skills.iter().cloned().collect(),
                delegates: config.delegates.iter().cloned().collect(),
                prompt_sha256: String::new(),
                removed: false,
            });
            let row_digest = prompt_digest(&row.prompt);
            let prompt_is_shipped = row.prompt.is_empty()
                || baseline.prompt_sha256 == row_digest
                || SHIPPED_BEFORE_OFFERINGS.contains(&(name, row_digest.as_str()));
            let prompt_changed =
                prompt_is_shipped && prompt_digest(&row.prompt) != prompt_digest(&template.prompt);
            let counts = |config: &BotConfig| {
                (
                    config.tools.len(),
                    config.skills.len(),
                    config.delegates.len(),
                )
            };
            let before = counts(&config);
            // The title and description are filled only where the row has none;
            // a value the row already holds, shipped or edited, is kept.
            let metadata_filled = (config.title.is_none() && template.config.title.is_some())
                || (config.description.is_none() && template.config.description.is_some());
            config.title = config.title.or_else(|| template.config.title.clone());
            config.description = config
                .description
                .or_else(|| template.config.description.clone());
            add_gained(&mut config.tools, &template.config.tools, &baseline.tools);
            add_gained(
                &mut config.skills,
                &template.config.skills,
                &baseline.skills,
            );
            add_gained(
                &mut config.delegates,
                &template.config.delegates,
                &baseline.delegates,
            );
            if counts(&config) != before || prompt_changed || metadata_filled {
                let prompt = if prompt_changed {
                    template.prompt.as_str()
                } else {
                    row.prompt.as_str()
                };
                self.store.update_bot(
                    user_id,
                    name,
                    &serde_json::to_value(&config)?,
                    prompt,
                    row.enabled,
                )?;
                rows_changed = true;
            }
            // The record keeps everything offered before, plus this template.
            let mut next = BotOffering::of(template);
            next.tools.extend(baseline.tools);
            next.skills.extend(baseline.skills);
            next.delegates.extend(baseline.delegates);
            offerings.bots.insert(name.to_owned(), next);
        }
        if offerings != original {
            self.store
                .set_fleet_offerings(user_id, &serde_json::to_string(&offerings)?)?;
        }
        if inserted > 0 || rows_changed {
            self.evict(user_id);
        }
        Ok(inserted)
    }

    /// The acting user's rows, seeding the default fleet when the user has
    /// none. Rows are returned even when the fleet is structurally invalid so
    /// the console can show what needs fixing.
    #[allow(dead_code)]
    pub fn rows(&self, user_id: &str) -> Result<Vec<StoredBot>> {
        self.seed(user_id)?;
        self.store.list_bots(user_id)
    }

    /// One row of the acting user, seeding first. Another user's bot is
    /// indistinguishable from a missing one.
    pub fn row(&self, user_id: &str, name: &str) -> Result<Option<StoredBot>> {
        self.seed(user_id)?;
        self.store.get_bot(user_id, name)
    }

    /// The acting user's fleet rows as `LoadedBot`s, without validating the
    /// fleet. Used to build a candidate set for an update/delete check.
    pub fn candidates(&self, user_id: &str) -> Result<Vec<LoadedBot>> {
        let rows = self.rows(user_id)?;
        self.rows_to_bots(rows, user_id)
    }

    /// The acting user's validated fleet. Cached until [`Self::invalidate`].
    /// A fleet that fails validation is not cached and every caller fails
    /// closed with the validation error.
    pub fn load(&self, user_id: &str) -> Result<Arc<Fleet>> {
        if let Some(fleet) = self
            .cache
            .read()
            .unwrap_or_else(|error| error.into_inner())
            .get(user_id)
        {
            return Ok(fleet.clone());
        }
        let bots = self.candidates(user_id)?;
        Self::validate_fleet(&bots)?;
        self.catalog
            .effective(&self.store, user_id)?
            .validate_bot_skills(&bots)?;
        let fleet: Fleet = bots
            .into_iter()
            .map(|bot| (bot.config.name.clone(), bot))
            .collect();
        let fleet = Arc::new(fleet);
        self.cache
            .write()
            .unwrap_or_else(|error| error.into_inner())
            .insert(user_id.to_owned(), fleet.clone());
        Ok(fleet)
    }

    /// Console-facing summaries of the acting user's rows. No prompts.
    pub fn configured(&self, user_id: &str) -> Result<Vec<ConfiguredBot>> {
        let rows = self.rows(user_id)?;
        let bots = self.rows_to_bots(rows, user_id)?;
        Ok(bots
            .into_iter()
            .map(|bot| ConfiguredBot {
                id: bot.config.name,
                title: bot.config.title,
                description: bot.config.description,
                role: bot.config.role.as_str().to_owned(),
                enabled: bot.config.enabled,
                model: bot.config.model,
                tools: bot.config.tools,
                skills: bot.config.skills,
                require_approval: bot.config.require_approval,
                strict_tools: bot.config.strict_tools,
                packs: bot.config.packs,
            })
            .collect())
    }

    /// Whether a shipped template with this id exists.
    pub fn has_template(&self, name: &str) -> bool {
        self.templates
            .iter()
            .any(|template| template.config.name == name)
    }

    /// Every shipped template, with whether the acting user still has its row.
    /// A bot the owner removed shows as not installed; nothing else is read.
    pub fn template_catalog(&self, user_id: &str) -> Result<Vec<CatalogEntry>> {
        let rows = self.rows(user_id)?;
        Ok(self
            .templates
            .iter()
            .map(|template| CatalogEntry {
                name: template.config.name.clone(),
                title: template.config.title.clone(),
                description: template.config.description.clone(),
                role: template.config.role.as_str().to_owned(),
                catalog_only: template.config.catalog_only,
                installed: rows.iter().any(|row| row.name == template.config.name),
                enabled: rows
                    .iter()
                    .any(|row| row.name == template.config.name && row.enabled),
            })
            .collect())
    }

    /// Put one shipped template back into the acting user's fleet: the
    /// explicit "Add to my team" action. Returns `false` when there is no such
    /// template or the user already has a row with that name. The fleet the
    /// install would produce is validated first, and the row and its offering
    /// record are written together, so a later upgrade treats the bot like any
    /// other shipped bot the owner kept.
    pub fn install_template(&self, user_id: &str, name: &str) -> Result<bool> {
        let Some(template) = self
            .templates
            .iter()
            .find(|template| template.config.name == name)
        else {
            return Ok(false);
        };
        // Reads (and seeds) the user first, so the lock below is taken alone.
        let mut candidate = self.candidates(user_id)?;
        if candidate.iter().any(|bot| bot.config.name == name) {
            return Ok(false);
        }
        candidate.push(template.clone());
        Self::validate_fleet(&candidate)?;

        let user_lock = self.user_lock(user_id);
        let _guard = user_lock.lock().unwrap_or_else(|error| error.into_inner());
        let mut offerings = self.offerings(user_id)?;
        let config = row_config(template)?;
        if !self.store.insert_bot(
            user_id,
            name,
            &config,
            &template.prompt,
            template.config.enabled,
        )? {
            return Ok(false);
        }
        // Carry the earlier offerings forward, as an upgrade does, so anything
        // the owner removed before stays recorded as removed.
        let mut next = BotOffering::of(template);
        if let Some(previous) = offerings.bots.get(name) {
            next.tools.extend(previous.tools.iter().cloned());
            next.skills.extend(previous.skills.iter().cloned());
            next.delegates.extend(previous.delegates.iter().cloned());
        }
        offerings.bots.insert(name.to_owned(), next);
        self.store
            .set_fleet_offerings(user_id, &serde_json::to_string(&offerings)?)?;
        self.evict(user_id);
        Ok(true)
    }

    /// Record that the owner removed a shipped bot, so upgrades do not bring
    /// it back; "Add to my team" ([`Self::install_template`]) clears the flag.
    /// Call after the row is deleted. A name that is not a template is a no-op.
    pub fn mark_removed(&self, user_id: &str, name: &str) -> Result<()> {
        let Some(template) = self
            .templates
            .iter()
            .find(|template| template.config.name == name)
        else {
            return Ok(());
        };
        let user_lock = self.user_lock(user_id);
        let _guard = user_lock.lock().unwrap_or_else(|error| error.into_inner());
        let mut offerings = self.offerings(user_id)?;
        offerings
            .bots
            .entry(name.to_owned())
            .or_insert_with(|| BotOffering::of(template))
            .removed = true;
        self.store
            .set_fleet_offerings(user_id, &serde_json::to_string(&offerings)?)?;
        Ok(())
    }

    /// The acting user's effective skill ids: shipped catalog ∪ own rows.
    pub fn effective_skill_ids(&self, user_id: &str) -> Result<Vec<String>> {
        Ok(self.catalog.effective(&self.store, user_id)?.skill_ids())
    }

    /// Drop the cached fleet after a bot write so the next read sees the new
    /// rows.
    pub fn invalidate(&self, user_id: &str) {
        self.evict(user_id);
        self.upgraded
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .remove(user_id);
    }

    /// Drop the cached fleet only; the upgrade mark stays set.
    fn evict(&self, user_id: &str) {
        self.cache
            .write()
            .unwrap_or_else(|error| error.into_inner())
            .remove(user_id);
    }

    fn rows_to_bots(&self, rows: Vec<StoredBot>, user_id: &str) -> Result<Vec<LoadedBot>> {
        let mut bots = Vec::with_capacity(rows.len());
        for row in rows {
            if !safe_bot_label(&row.name) {
                return Err(SeraError::Config(format!(
                    "bot '{}' has an invalid id",
                    row.name
                )));
            }
            let mut config: BotConfig = serde_json::from_value(row.config).map_err(|_| {
                SeraError::Config(format!("bot '{}' has an invalid stored config", row.name))
            })?;
            config.name = row.name.clone();
            config.enabled = row.enabled;
            // Rows saved before a tool rename keep working under the new name.
            rename_legacy_tools(&mut config);
            // The console overlay is the admin's alone. Seed templates are
            // raw, so members never inherit it.
            if user_id == self.admin_user_id {
                apply_bot_config_override(&self.config, &mut config);
            }
            bots.push(LoadedBot {
                config,
                prompt: row.prompt,
            });
        }
        Ok(bots)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::admin::BotConfigOverlay;
    use crate::config::BotConfig;
    use crate::orchestration::BotRole;

    fn config() -> Config {
        let root = std::env::temp_dir().join(format!("serabot-fleet-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        Config {
            base_dir: root.canonicalize().unwrap(),
            ..Config::default()
        }
    }

    fn bot(name: &str, role: BotRole, delegates: Vec<String>, enabled: bool) -> LoadedBot {
        LoadedBot {
            config: BotConfig {
                title: None,
                description: None,
                name: name.into(),
                trigger: "command".into(),
                model: None,
                system_prompt: String::new(),
                skills: vec![],
                tools: vec![],
                require_approval: vec![],
                enabled,
                temperature: None,
                thinking: None,
                role,
                delegates,
                route: None,
                fallbacks: Vec::new(),
                failover: Default::default(),
                catalog_only: false,
                strict_tools: false,
                packs: Vec::new(),
            },
            prompt: format!("{name} prompt"),
        }
    }

    fn templates() -> Vec<LoadedBot> {
        vec![
            bot("main", BotRole::Orchestrator, vec!["analyst".into()], true),
            bot("analyst", BotRole::Specialist, vec![], true),
        ]
    }

    fn registry(store: &Store, config: Config) -> FleetRegistry {
        FleetRegistry::new(
            Arc::new(config),
            store.clone(),
            templates(),
            Arc::new(SkillCatalog::load(&Config::default()).unwrap()),
        )
        .unwrap()
    }

    fn member(store: &Store) -> String {
        store
            .create_user("microsoft:fleet-member", "f@example.example", "F")
            .unwrap()
            .id
    }

    /// `serabot fleet reseed` replaces the rows wholesale: an edited prompt, a
    /// narrowed tool list, and a scaffolded bot the templates do not know all
    /// disappear, and the shipped templates are written back.
    #[test]
    fn reseed_replaces_the_rows_with_the_shipped_templates() {
        let store = Store::open_in_memory(384).unwrap();
        let admin = store.admin_user_id().unwrap();
        let registry = registry(&store, config());
        registry.seed(&admin).unwrap();

        // Customize one row and add a bot the templates do not contain.
        store
            .set_bot_prompt(&admin, "main", "edited by the operator")
            .unwrap();
        store
            .upsert_bot(
                &admin,
                "custom",
                &serde_json::to_value(bot("custom", BotRole::Specialist, vec![], false).config)
                    .unwrap(),
                "custom prompt",
                false,
            )
            .unwrap();

        let written = reseed_user(&store, &admin, &templates()).unwrap();
        assert_eq!(written, 2);

        let rows = store.list_bots(&admin).unwrap();
        let names: Vec<&str> = rows.iter().map(|row| row.name.as_str()).collect();
        assert_eq!(names, vec!["analyst", "main"]);
        let main = rows.iter().find(|row| row.name == "main").unwrap();
        assert_eq!(main.prompt, "main prompt");
        assert!(rows.iter().all(|row| row.name != "custom"));
    }

    #[test]
    fn seeds_each_user_from_templates_once() {
        let store = Store::open_in_memory(384).unwrap();
        let admin = store.admin_user_id().unwrap();
        let registry = registry(&store, config());
        assert_eq!(registry.seed(&admin).unwrap(), 2);
        assert_eq!(registry.seed(&admin).unwrap(), 0);
        let member = member(&store);
        assert_eq!(registry.seed(&member).unwrap(), 2);
        assert_eq!(store.count_bots(&admin).unwrap(), 2);
        assert_eq!(store.count_bots(&member).unwrap(), 2);
        let admin_main = registry.row(&admin, "main").unwrap().unwrap();
        assert_eq!(admin_main.prompt, "main prompt");
        let member_main = registry.row(&member, "main").unwrap().unwrap();
        assert_eq!(member_main.prompt, "main prompt");
        // Loading seeds lazily too, for accounts created before phase 3 or
        // through a path that did not run the post-login hook.
        let other = store
            .create_user("microsoft:fleet-other", "o@example.example", "O")
            .unwrap()
            .id;
        assert!(registry.load(&other).unwrap().contains_key("main"));
        assert_eq!(store.count_bots(&other).unwrap(), 2);
    }

    #[test]
    fn repairs_empty_prompts_left_by_the_migration() {
        let store = Store::open_in_memory(384).unwrap();
        let admin = store.admin_user_id().unwrap();
        store
            .upsert_bot(
                &admin,
                "main",
                &serde_json::to_value(&templates()[0].config).unwrap(),
                "",
                true,
            )
            .unwrap();
        let registry = registry(&store, config());
        // `analyst` is a template the row-only user never had: it is inserted.
        assert_eq!(registry.seed(&admin).unwrap(), 1);
        assert_eq!(
            registry.row(&admin, "main").unwrap().unwrap().prompt,
            "main prompt"
        );
    }

    #[test]
    fn fleet_validation_is_per_user() {
        let store = Store::open_in_memory(384).unwrap();
        let admin = store.admin_user_id().unwrap();
        let member = member(&store);
        let registry = registry(&store, config());
        assert!(registry.load(&admin).is_ok());
        assert!(registry.load(&member).is_ok());

        // Disabling the member's orchestrator breaks only the member's fleet.
        let member_main = store.get_bot(&member, "main").unwrap().unwrap();
        assert!(
            store
                .update_bot(
                    &member,
                    "main",
                    &member_main.config,
                    &member_main.prompt,
                    false
                )
                .unwrap()
        );
        registry.invalidate(&member);
        let error = registry.load(&member).unwrap_err();
        assert!(
            error
                .to_string()
                .contains("exactly one enabled orchestrator"),
            "{error}"
        );
        assert!(registry.load(&admin).is_ok());

        // A delegate that resolves only outside the user's fleet is invalid.
        assert!(
            store
                .update_bot(
                    &member,
                    "main",
                    &member_main.config,
                    &member_main.prompt,
                    true
                )
                .unwrap()
        );
        assert!(store.delete_bot(&member, "analyst").unwrap());
        registry.mark_removed(&member, "analyst").unwrap();
        registry.invalidate(&member);
        let error = registry.load(&member).unwrap_err();
        assert!(error.to_string().contains("delegate analyst"), "{error}");
        assert!(registry.load(&admin).is_ok());
    }

    /// A tool change written to a bot is what the very next turn loads: the
    /// turn loop reads the fleet on every step, so once the API invalidates
    /// after a write nothing stale can stay cached per conversation.
    #[test]
    fn a_tool_change_is_seen_by_the_next_load_after_invalidate() {
        let store = Store::open_in_memory(384).unwrap();
        let member = member(&store);
        let registry = registry(&store, config());
        let before = registry.load(&member).unwrap();
        assert!(before.get("analyst").unwrap().config.tools.is_empty());

        let row = store.get_bot(&member, "analyst").unwrap().unwrap();
        let mut config = row.config.clone();
        config["tools"] = serde_json::json!(["memory_save", "local_list"]);
        assert!(
            store
                .update_bot(&member, "analyst", &config, &row.prompt, true)
                .unwrap()
        );
        // Without invalidate the cache still answers; the API always calls it.
        assert!(
            registry
                .load(&member)
                .unwrap()
                .get("analyst")
                .unwrap()
                .config
                .tools
                .is_empty()
        );
        registry.invalidate(&member);
        let after = registry.load(&member).unwrap();
        assert_eq!(
            after.get("analyst").unwrap().config.tools,
            vec!["memory_save".to_owned(), "local_list".to_owned()]
        );
    }

    #[test]
    fn admin_overlay_applies_only_to_the_admin() {
        let store = Store::open_in_memory(384).unwrap();
        let admin = store.admin_user_id().unwrap();
        let member = member(&store);
        let mut config = config();
        config.bot_config_overrides.insert(
            "main".into(),
            BotConfigOverlay {
                tools: Some(vec!["skill_list".into()]),
                ..BotConfigOverlay::default()
            },
        );
        let registry = registry(&store, config);
        let admin_main = registry.load(&admin).unwrap()["main"].clone();
        assert_eq!(admin_main.config.tools, vec!["skill_list"]);
        let member_main = registry.load(&member).unwrap()["main"].clone();
        assert!(member_main.config.tools.is_empty());
    }

    #[test]
    fn repository_templates_seed_a_valid_fleet() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(2)
            .expect("repository root")
            .to_path_buf();
        let config = Config {
            base_dir: root.canonicalize().unwrap(),
            ..Config::default()
        };
        let templates =
            crate::config::load_bots(&config, &config.fleet.bots_dir).expect("seed templates");
        assert!(templates.len() >= 13, "the shipped fleet has thirteen bots");
        let catalog_only = templates
            .iter()
            .filter(|template| template.config.catalog_only)
            .map(|template| template.config.name.as_str())
            .collect::<Vec<_>>();
        assert_eq!(
            catalog_only,
            [
                "planner",
                "product",
                "researcher",
                "support",
                "translator",
                "tutor",
                "writer"
            ],
            "the opt-in marketplace bots"
        );
        assert!(
            templates
                .iter()
                .filter(|template| template.config.catalog_only)
                .all(|template| template.config.enabled
                    && template.config.role == BotRole::Specialist),
            "marketplace bots ship enabled specialists"
        );
        let templates_total = templates.len();
        let catalog = Arc::new(SkillCatalog::load(&config).unwrap());
        let store = Store::open_in_memory(384).unwrap();
        let registry =
            FleetRegistry::new(Arc::new(config), store.clone(), templates, catalog).unwrap();
        let admin = store.admin_user_id().unwrap();
        // The seven catalog-only bots are listed but not seeded.
        assert_eq!(registry.seed(&admin).unwrap(), 15);
        let fleet = registry.load(&admin).unwrap();
        assert_eq!(fleet.len(), 15);
        assert!(!fleet.contains_key("researcher"));
        let listed = registry.template_catalog(&admin).unwrap();
        assert_eq!(listed.len(), templates_total);
        assert!(
            listed
                .iter()
                .any(|entry| entry.name == "researcher" && entry.catalog_only && !entry.installed)
        );
        assert!(fleet["main"].config.enabled);
        assert_eq!(fleet["main"].config.role, BotRole::Orchestrator);
        assert!(!fleet["legal"].config.enabled);
        assert!(!fleet["main"].prompt.is_empty());
        assert!(fleet["main"].prompt.contains("main bot"));
    }

    #[test]
    fn another_users_bot_is_invisible() {
        let store = Store::open_in_memory(384).unwrap();
        let admin = store.admin_user_id().unwrap();
        let member = member(&store);
        let registry = registry(&store, config());
        store
            .upsert_bot(
                &admin,
                "admin-only",
                &serde_json::to_value(&templates()[1].config).unwrap(),
                "admin only",
                true,
            )
            .unwrap();
        assert!(registry.row(&admin, "admin-only").unwrap().is_some());
        assert!(registry.row(&member, "admin-only").unwrap().is_none());
        assert!(!registry.load(&member).unwrap().contains_key("admin-only"));
    }

    /// A `main` + `analyst` fleet whose `main` offers the given tools and
    /// prompt, for simulating successive template releases.
    fn versioned(tools: &[&str], prompt: &str) -> Vec<LoadedBot> {
        let mut main = bot("main", BotRole::Orchestrator, vec!["analyst".into()], true);
        main.config.tools = tools.iter().map(|tool| (*tool).to_owned()).collect();
        main.prompt = prompt.into();
        vec![main, bot("analyst", BotRole::Specialist, vec![], true)]
    }

    fn registry_with(store: &Store, templates: Vec<LoadedBot>) -> FleetRegistry {
        FleetRegistry::new(
            Arc::new(config()),
            store.clone(),
            templates,
            Arc::new(SkillCatalog::load(&Config::default()).unwrap()),
        )
        .unwrap()
    }

    fn config_of(store: &Store, user_id: &str, name: &str) -> BotConfig {
        let row = store.get_bot(user_id, name).unwrap().unwrap();
        serde_json::from_value(row.config).unwrap()
    }

    /// A pre-0.19 `main` row with no offering record gains the local folder
    /// tools; a text the registry does not recognize is the owner's and stays.
    #[test]
    fn an_existing_row_without_a_record_gains_the_new_tools() {
        let store = Store::open_in_memory(384).unwrap();
        let admin = store.admin_user_id().unwrap();
        let old = versioned(&["delegate", "memory_save"], "old prompt");
        store
            .upsert_bot(
                &admin,
                "main",
                &serde_json::to_value(&old[0].config).unwrap(),
                "old prompt",
                true,
            )
            .unwrap();
        let registry = registry_with(
            &store,
            versioned(
                &[
                    "delegate",
                    "memory_save",
                    "local_list",
                    "local_read",
                    "local_write",
                ],
                "new prompt",
            ),
        );
        assert_eq!(registry.seed(&admin).unwrap(), 1);
        assert_eq!(
            config_of(&store, &admin, "main").tools,
            vec![
                "delegate",
                "memory_save",
                "local_list",
                "local_read",
                "local_write"
            ]
        );
        assert_eq!(
            store.get_bot(&admin, "main").unwrap().unwrap().prompt,
            "old prompt"
        );
    }

    /// A tool the owner removed after an offering is not added back, while a
    /// tool the template gains later is.
    #[test]
    fn a_tool_the_owner_removed_stays_removed() {
        let store = Store::open_in_memory(384).unwrap();
        let admin = store.admin_user_id().unwrap();
        registry_with(&store, versioned(&["delegate", "memory_save"], "v1"))
            .seed(&admin)
            .unwrap();
        let mut config = config_of(&store, &admin, "main");
        config.tools.retain(|tool| tool != "memory_save");
        let row = store.get_bot(&admin, "main").unwrap().unwrap();
        store
            .update_bot(
                &admin,
                "main",
                &serde_json::to_value(&config).unwrap(),
                &row.prompt,
                true,
            )
            .unwrap();

        let next = registry_with(
            &store,
            versioned(&["delegate", "memory_save", "local_list"], "v1"),
        );
        next.seed(&admin).unwrap();
        assert_eq!(
            config_of(&store, &admin, "main").tools,
            vec!["delegate", "local_list"]
        );
    }

    /// An unedited shipped prompt is replaced by the new one; an owner's edit
    /// is kept, and one user's upgrade never touches another user's rows.
    #[test]
    fn an_unedited_prompt_upgrades_and_an_edited_one_is_kept() {
        let store = Store::open_in_memory(384).unwrap();
        let admin = store.admin_user_id().unwrap();
        let member = member(&store);
        registry_with(&store, versioned(&["delegate"], "v1 prompt"))
            .seed(&admin)
            .unwrap();
        let v1 = registry_with(&store, versioned(&["delegate"], "v1 prompt"));
        v1.seed(&member).unwrap();
        store
            .set_bot_prompt(&member, "main", "the member's own wording")
            .unwrap();

        registry_with(&store, versioned(&["delegate"], "v2 prompt"))
            .seed(&admin)
            .unwrap();
        assert_eq!(
            store.get_bot(&admin, "main").unwrap().unwrap().prompt,
            "v2 prompt"
        );
        assert_eq!(
            store.get_bot(&member, "main").unwrap().unwrap().prompt,
            "the member's own wording"
        );
    }

    /// A template bot the user lacks is inserted, but a bot the owner deleted
    /// after its offering is not brought back.
    #[test]
    fn a_new_template_bot_reaches_existing_users_and_a_deleted_one_stays_deleted() {
        let store = Store::open_in_memory(384).unwrap();
        let admin = store.admin_user_id().unwrap();
        let first = registry_with(&store, versioned(&[], "v1"));
        first.seed(&admin).unwrap();
        store.delete_bot(&admin, "analyst").unwrap();
        first.mark_removed(&admin, "analyst").unwrap();

        let mut templates = versioned(&[], "v1");
        templates.push(bot("watcher", BotRole::Specialist, vec![], true));
        let next = registry_with(&store, templates);
        assert_eq!(next.seed(&admin).unwrap(), 1);
        assert!(store.get_bot(&admin, "watcher").unwrap().is_some());
        assert!(store.get_bot(&admin, "analyst").unwrap().is_none());
    }

    /// Once upgraded, a second run writes nothing: same rows, same timestamps,
    /// same record.
    #[test]
    fn running_the_upgrade_twice_is_a_no_op() {
        let store = Store::open_in_memory(384).unwrap();
        let admin = store.admin_user_id().unwrap();
        let old = versioned(&["delegate"], "old prompt");
        store
            .upsert_bot(
                &admin,
                "main",
                &serde_json::to_value(&old[0].config).unwrap(),
                "old prompt",
                true,
            )
            .unwrap();
        let registry = registry_with(&store, versioned(&["delegate", "local_list"], "new"));
        assert_eq!(registry.seed(&admin).unwrap(), 1);
        let rows = store.list_bots(&admin).unwrap();
        let record = store.fleet_offerings(&admin).unwrap();
        assert!(record.is_some());

        assert_eq!(registry.seed(&admin).unwrap(), 0);
        let again = store.list_bots(&admin).unwrap();
        let names = |rows: &[StoredBot]| {
            rows.iter()
                .map(|row| {
                    (
                        row.name.clone(),
                        row.config.to_string(),
                        row.prompt.clone(),
                        row.updated_at,
                    )
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(names(&rows), names(&again));
        assert_eq!(store.fleet_offerings(&admin).unwrap(), record);
    }

    /// The shipped `main` template gains the local folder tools and the
    /// telegram document tool; a pre-0.19 row (no record, 0.18 tools, and a
    /// prompt the registry does not know) keeps its text.
    #[test]
    fn repository_templates_upgrade_a_pre_0_19_main_row() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(2)
            .expect("repository root")
            .to_path_buf();
        let config = Config {
            base_dir: root.canonicalize().unwrap(),
            ..Config::default()
        };
        let templates =
            crate::config::load_bots(&config, &config.fleet.bots_dir).expect("seed templates");
        let shipped = templates
            .iter()
            .find(|bot| bot.config.name == "main")
            .unwrap()
            .config
            .clone();
        let old_tools: Vec<String> = shipped
            .tools
            .iter()
            .filter(|tool| !tool.starts_with("local_") && tool.as_str() != "telegram_send_document")
            .cloned()
            .collect();
        let store = Store::open_in_memory(384).unwrap();
        let admin = store.admin_user_id().unwrap();
        let old = BotConfig {
            title: None,
            description: None,
            tools: old_tools,
            ..shipped
        };
        store
            .upsert_bot(
                &admin,
                "main",
                &serde_json::to_value(&old).unwrap(),
                "a pre-0.19 prompt",
                true,
            )
            .unwrap();
        let catalog = Arc::new(SkillCatalog::load(&config).unwrap());
        let registry =
            FleetRegistry::new(Arc::new(config), store.clone(), templates, catalog).unwrap();
        registry.seed(&admin).unwrap();
        let tools = config_of(&store, &admin, "main").tools;
        for tool in [
            "local_list",
            "local_read",
            "local_write",
            "telegram_send_document",
        ] {
            assert!(tools.iter().any(|name| name == tool), "{tool}");
        }
        assert_eq!(
            store.get_bot(&admin, "main").unwrap().unwrap().prompt,
            "a pre-0.19 prompt"
        );
    }

    /// Every shipped bot reaches an existing user with the local folder tools:
    /// the upgrade adds what the template gained and keeps the owner's prompt.
    #[test]
    fn shipped_bots_gain_the_local_read_tools_on_upgrade() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(2)
            .expect("repository root")
            .to_path_buf();
        let config = Config {
            base_dir: root.canonicalize().unwrap(),
            ..Config::default()
        };
        let templates =
            crate::config::load_bots(&config, &config.fleet.bots_dir).expect("seed templates");
        let expected: Vec<(String, Vec<String>)> = templates
            .iter()
            .map(|bot| {
                let local = bot
                    .config
                    .tools
                    .iter()
                    .filter(|tool| tool.starts_with("local_"))
                    .cloned()
                    .collect();
                (bot.config.name.clone(), local)
            })
            .collect();
        assert!(
            expected
                .iter()
                .any(|(name, tools)| name == "analyst" && tools.len() >= 5),
            "analyst ships the local folder tools"
        );
        let store = Store::open_in_memory(384).unwrap();
        let admin = store.admin_user_id().unwrap();
        for bot in &templates {
            // An existing row from before 0.24: no local folder tools at all.
            let mut old = bot.config.clone();
            old.tools.retain(|tool| !tool.starts_with("local_"));
            store
                .upsert_bot(
                    &admin,
                    &bot.config.name,
                    &serde_json::to_value(&old).unwrap(),
                    "the owner's own prompt",
                    true,
                )
                .unwrap();
        }
        let catalog = Arc::new(SkillCatalog::load(&config).unwrap());
        let registry =
            FleetRegistry::new(Arc::new(config), store.clone(), templates, catalog).unwrap();
        registry.seed(&admin).unwrap();
        for (name, local) in &expected {
            let tools = config_of(&store, &admin, name).tools;
            for tool in local {
                assert!(tools.contains(tool), "{name} lacks {tool}");
            }
            assert_eq!(
                store.get_bot(&admin, name).unwrap().unwrap().prompt,
                "the owner's own prompt",
                "{name}"
            );
        }
        let analyst = config_of(&store, &admin, "analyst").tools;
        assert!(analyst.iter().any(|tool| tool == "local_read_many"));
        assert!(!analyst.iter().any(|tool| tool == "local_write"));
    }

    /// A template bot added to `main.delegates` reaches an existing user: the
    /// bot row is inserted and `main` gains the delegate.
    #[test]
    fn a_new_template_bot_joins_an_existing_users_main_delegates() {
        let store = Store::open_in_memory(384).unwrap();
        let admin = store.admin_user_id().unwrap();
        registry_with(&store, versioned(&[], "v1"))
            .seed(&admin)
            .unwrap();
        assert_eq!(config_of(&store, &admin, "main").delegates, vec!["analyst"]);

        let mut templates = versioned(&[], "v1");
        templates[0].config.delegates.push("watcher".into());
        templates.push(bot("watcher", BotRole::Specialist, vec![], true));
        assert_eq!(registry_with(&store, templates).seed(&admin).unwrap(), 1);
        assert!(store.get_bot(&admin, "watcher").unwrap().is_some());
        assert_eq!(
            config_of(&store, &admin, "main").delegates,
            vec!["analyst", "watcher"]
        );
    }

    /// The 0.18 main prompt, copied byte for byte from `release/0.19.0`, is
    /// recognised as shipped with or without CRLF line endings and is replaced.
    #[test]
    fn the_shipped_0_18_main_prompt_is_replaced_with_or_without_crlf() {
        const MAIN_0_18: &str = include_str!("fixtures/main_0_18_prompt.txt");
        for prompt in [MAIN_0_18.to_owned(), MAIN_0_18.replace('\n', "\r\n")] {
            let store = Store::open_in_memory(384).unwrap();
            let admin = store.admin_user_id().unwrap();
            let old = versioned(&["delegate"], "x");
            store
                .upsert_bot(
                    &admin,
                    "main",
                    &serde_json::to_value(&old[0].config).unwrap(),
                    &prompt,
                    true,
                )
                .unwrap();
            registry_with(&store, versioned(&["delegate"], "v2 prompt"))
                .seed(&admin)
                .unwrap();
            assert_eq!(
                store.get_bot(&admin, "main").unwrap().unwrap().prompt,
                "v2 prompt"
            );
        }
    }

    /// An unreadable offering record is logged and replaced by defaults; the
    /// fleet still upgrades and the record is valid JSON afterwards.
    #[test]
    fn an_unreadable_offering_record_does_not_fail_the_fleet() {
        let store = Store::open_in_memory(384).unwrap();
        let admin = store.admin_user_id().unwrap();
        registry_with(&store, versioned(&["delegate"], "v1"))
            .seed(&admin)
            .unwrap();
        store.set_fleet_offerings(&admin, "not json {").unwrap();

        let next = registry_with(&store, versioned(&["delegate", "local_list"], "v1"));
        assert_eq!(next.seed(&admin).unwrap(), 0);
        assert_eq!(
            config_of(&store, &admin, "main").tools,
            vec!["delegate", "local_list"]
        );
        let record = store.fleet_offerings(&admin).unwrap().unwrap();
        assert!(serde_json::from_str::<serde_json::Value>(&record).is_ok());
    }

    /// A row whose stored config cannot be parsed is skipped with a warning:
    /// its text is left alone, other bots still upgrade, and seed succeeds.
    #[test]
    fn an_unparseable_row_is_skipped_and_the_rest_upgrade() {
        let store = Store::open_in_memory(384).unwrap();
        let admin = store.admin_user_id().unwrap();
        store
            .upsert_bot(
                &admin,
                "main",
                &serde_json::json!({"not": "a bot config"}),
                "owner text",
                true,
            )
            .unwrap();
        let registry = registry_with(&store, versioned(&["delegate"], "v2"));
        assert_eq!(registry.seed(&admin).unwrap(), 1);
        let main = store.get_bot(&admin, "main").unwrap().unwrap();
        assert_eq!(main.config, serde_json::json!({"not": "a bot config"}));
        assert_eq!(main.prompt, "owner text");
        assert!(store.get_bot(&admin, "analyst").unwrap().is_some());
    }

    /// Concurrent seeds for one user serialize: exactly one of them inserts
    /// the missing template bot.
    #[test]
    fn concurrent_seeds_for_one_user_insert_each_bot_once() {
        let path =
            std::env::temp_dir().join(format!("serabot-fleet-race-{}.db", uuid::Uuid::new_v4()));
        let store = Store::open(&path, 384, 5000).unwrap();
        let admin = store.admin_user_id().unwrap();
        let registry = registry_with(&store, versioned(&[], "v1"));
        let total: usize = std::thread::scope(|scope| {
            let handles: Vec<_> = (0..8)
                .map(|_| {
                    let registry = registry.clone();
                    let admin = admin.clone();
                    scope.spawn(move || registry.seed(&admin).unwrap())
                })
                .collect();
            handles
                .into_iter()
                .map(|handle| handle.join().unwrap())
                .sum()
        });
        assert_eq!(total, 2);
        assert_eq!(store.count_bots(&admin).unwrap(), 2);
    }

    /// The upgrade runs once per user per process: the mark is set after the
    /// first seed and cleared by `invalidate`.
    /// `versioned` plus a `watcher` specialist, titled, that the owner may
    /// remove (no delegate points at it).
    fn with_watcher(tools: &[&str]) -> Vec<LoadedBot> {
        let mut templates = versioned(&[], "v1");
        let mut watcher = bot("watcher", BotRole::Specialist, vec![], true);
        watcher.config.title = Some("Watcher".into());
        watcher.config.description = Some("Monitors sources.".into());
        watcher.config.tools = tools.iter().map(|tool| (*tool).to_owned()).collect();
        templates.push(watcher);
        templates
    }

    /// An existing row without a title or description is filled from the
    /// template; a title the row already holds is kept.
    #[test]
    fn an_existing_row_gains_a_missing_title_and_keeps_an_edited_one() {
        let store = Store::open_in_memory(384).unwrap();
        let admin = store.admin_user_id().unwrap();
        let member = member(&store);
        // Both users start from a template with no metadata (an older release).
        registry_with(&store, versioned(&[], "v1"))
            .seed(&admin)
            .unwrap();
        registry_with(&store, versioned(&[], "v1"))
            .seed(&member)
            .unwrap();
        assert!(config_of(&store, &member, "main").title.is_none());

        // The member's own main already carries a title the owner chose.
        let row = store.get_bot(&member, "main").unwrap().unwrap();
        let mut edited = row.config.clone();
        edited["title"] = serde_json::json!("My Boss");
        store
            .update_bot(&member, "main", &edited, &row.prompt, true)
            .unwrap();

        let mut templates = versioned(&[], "v1");
        templates[0].config.title = Some("Main".into());
        templates[0].config.description = Some("Your front door.".into());
        templates[1].config.title = Some("Analyst".into());
        let next = registry_with(&store, templates);
        // Filling metadata is an update, not an insert.
        assert_eq!(next.seed(&admin).unwrap(), 0);
        assert_eq!(next.seed(&member).unwrap(), 0);

        let admin_main = config_of(&store, &admin, "main");
        assert_eq!(admin_main.title.as_deref(), Some("Main"));
        assert_eq!(admin_main.description.as_deref(), Some("Your front door."));
        assert_eq!(
            config_of(&store, &admin, "analyst").title.as_deref(),
            Some("Analyst")
        );
        let member_main = config_of(&store, &member, "main");
        assert_eq!(member_main.title.as_deref(), Some("My Boss"));
        assert_eq!(member_main.description.as_deref(), Some("Your front door."));
        // The prompt is untouched by a metadata-only upgrade.
        assert_eq!(store.get_bot(&admin, "main").unwrap().unwrap().prompt, "v1");
    }

    /// The catalog marks a removed template as not installed; installing it
    /// restores the row with its title, and a second install does nothing.
    #[test]
    fn catalog_lists_a_removed_bot_and_install_restores_it() {
        let store = Store::open_in_memory(384).unwrap();
        let admin = store.admin_user_id().unwrap();
        let registry = registry_with(&store, with_watcher(&["fetch_url"]));
        registry.seed(&admin).unwrap();
        let entry = |catalog: &[CatalogEntry], name: &str| {
            catalog
                .iter()
                .find(|entry| entry.name == name)
                .cloned()
                .unwrap()
        };
        let catalog = registry.template_catalog(&admin).unwrap();
        assert!(entry(&catalog, "watcher").installed);
        assert_eq!(entry(&catalog, "watcher").title.as_deref(), Some("Watcher"));
        assert_eq!(entry(&catalog, "watcher").role, "specialist");

        store.delete_bot(&admin, "watcher").unwrap();
        let catalog = registry.template_catalog(&admin).unwrap();
        assert!(!entry(&catalog, "watcher").installed);
        assert!(entry(&catalog, "main").installed);
        // A removed bot is not seeded back by the upgrade on the next read.
        assert_eq!(registry.seed(&admin).unwrap(), 0);
        assert!(store.get_bot(&admin, "watcher").unwrap().is_none());

        assert!(registry.has_template("watcher"));
        assert!(!registry.has_template("ghost"));
        assert!(registry.install_template(&admin, "watcher").unwrap());
        let restored = store.get_bot(&admin, "watcher").unwrap().unwrap();
        assert!(restored.enabled);
        assert_eq!(restored.config["title"], "Watcher");
        assert!(
            registry
                .template_catalog(&admin)
                .unwrap()
                .iter()
                .any(|entry| entry.name == "watcher" && entry.installed)
        );
        // Installing a bot that is already there, or an unknown one, is a no-op.
        assert!(!registry.install_template(&admin, "watcher").unwrap());
        assert!(!registry.install_template(&admin, "ghost").unwrap());
        assert_eq!(store.count_bots(&admin).unwrap(), 3);
    }

    /// Install writes only the acting user's row: another user's removed bot
    /// stays removed, and their catalog still says so.
    #[test]
    fn install_is_scoped_to_the_acting_user() {
        let store = Store::open_in_memory(384).unwrap();
        let admin = store.admin_user_id().unwrap();
        let member = member(&store);
        let registry = registry_with(&store, with_watcher(&[]));
        registry.seed(&admin).unwrap();
        registry.seed(&member).unwrap();
        store.delete_bot(&member, "watcher").unwrap();
        registry.mark_removed(&member, "watcher").unwrap();
        store.delete_bot(&admin, "watcher").unwrap();
        registry.mark_removed(&admin, "watcher").unwrap();

        assert!(registry.install_template(&admin, "watcher").unwrap());
        assert!(store.get_bot(&admin, "watcher").unwrap().is_some());
        assert!(store.get_bot(&member, "watcher").unwrap().is_none());
        let member_catalog = registry.template_catalog(&member).unwrap();
        assert!(
            member_catalog
                .iter()
                .any(|entry| entry.name == "watcher" && !entry.installed)
        );
        // The member's record still holds the removal.
        assert_eq!(registry.seed(&member).unwrap(), 0);
        assert!(store.get_bot(&member, "watcher").unwrap().is_none());
    }

    /// The install records the offering, so the next template release reaches
    /// the restored bot like any other.
    #[test]
    fn an_installed_bot_takes_a_later_template_upgrade() {
        let store = Store::open_in_memory(384).unwrap();
        let admin = store.admin_user_id().unwrap();
        let registry = registry_with(&store, with_watcher(&["fetch_url"]));
        registry.seed(&admin).unwrap();
        store.delete_bot(&admin, "watcher").unwrap();
        registry.mark_removed(&admin, "watcher").unwrap();
        assert!(registry.install_template(&admin, "watcher").unwrap());
        assert!(
            store
                .fleet_offerings(&admin)
                .unwrap()
                .unwrap()
                .contains("\"watcher\"")
        );

        let next = registry_with(&store, with_watcher(&["fetch_url", "memory_search"]));
        next.seed(&admin).unwrap();
        assert_eq!(
            config_of(&store, &admin, "watcher").tools,
            vec!["fetch_url".to_owned(), "memory_search".to_owned()]
        );
    }

    /// A fleet whose `watcher` template is catalog-only (opt-in).
    fn with_catalog_only_watcher() -> Vec<LoadedBot> {
        let mut templates = with_watcher(&["fetch_url"]);
        templates[2].config.catalog_only = true;
        templates
    }

    /// A catalog-only template is listed for a fresh user as not installed and
    /// is not inserted by seed.
    #[test]
    fn a_catalog_only_template_is_listed_but_not_seeded() {
        let store = Store::open_in_memory(384).unwrap();
        let admin = store.admin_user_id().unwrap();
        let registry = registry_with(&store, with_catalog_only_watcher());
        assert_eq!(registry.seed(&admin).unwrap(), 2);
        assert!(store.get_bot(&admin, "watcher").unwrap().is_none());
        let catalog = registry.template_catalog(&admin).unwrap();
        let entry = catalog.iter().find(|e| e.name == "watcher").unwrap();
        assert!(entry.catalog_only && !entry.installed && !entry.enabled);
        assert!(registry.has_template("watcher"));
        // A later process does not add it either.
        let restarted = registry_with(&store, with_catalog_only_watcher());
        assert_eq!(restarted.seed(&admin).unwrap(), 0);
        assert!(store.get_bot(&admin, "watcher").unwrap().is_none());
    }

    /// Install adds the row as an ordinary bot, and a later seed or upgrade
    /// keeps it and still upgrades its tools.
    #[test]
    fn installing_a_catalog_only_bot_keeps_it_across_seeds() {
        let store = Store::open_in_memory(384).unwrap();
        let admin = store.admin_user_id().unwrap();
        let other = member(&store);
        let registry = registry_with(&store, with_catalog_only_watcher());
        registry.seed(&admin).unwrap();
        assert!(registry.install_template(&admin, "watcher").unwrap());
        assert!(!registry.install_template(&admin, "watcher").unwrap());
        let stored = config_of(&store, &admin, "watcher");
        assert!(!stored.catalog_only);
        assert!(registry.load(&admin).unwrap().contains_key("watcher"));
        let catalog = registry.template_catalog(&admin).unwrap();
        assert!(
            catalog
                .iter()
                .any(|e| e.name == "watcher" && e.installed && e.enabled)
        );

        let mut next = with_catalog_only_watcher();
        next[2].config.tools.push("memory_search".into());
        let next = registry_with(&store, next);
        assert_eq!(next.seed(&admin).unwrap(), 0);
        assert_eq!(
            config_of(&store, &admin, "watcher").tools,
            vec!["fetch_url".to_owned(), "memory_search".to_owned()]
        );
        // Another user is unaffected.
        next.seed(&other).unwrap();
        assert!(store.get_bot(&other, "watcher").unwrap().is_none());
    }

    /// Removing an installed catalog-only bot keeps it out; installing again
    /// brings it back like any other shipped bot.
    #[test]
    fn a_removed_catalog_only_bot_is_not_reseeded_until_reinstalled() {
        let store = Store::open_in_memory(384).unwrap();
        let admin = store.admin_user_id().unwrap();
        let registry = registry_with(&store, with_catalog_only_watcher());
        registry.seed(&admin).unwrap();
        assert!(registry.install_template(&admin, "watcher").unwrap());
        store.delete_bot(&admin, "watcher").unwrap();
        registry.mark_removed(&admin, "watcher").unwrap();
        let restarted = registry_with(&store, with_catalog_only_watcher());
        assert_eq!(restarted.seed(&admin).unwrap(), 0);
        assert!(store.get_bot(&admin, "watcher").unwrap().is_none());
        assert!(restarted.install_template(&admin, "watcher").unwrap());
        let again = registry_with(&store, with_catalog_only_watcher());
        assert_eq!(again.seed(&admin).unwrap(), 0);
        assert!(store.get_bot(&admin, "watcher").unwrap().is_some());
    }

    /// `fleet reseed` writes the default fleet only.
    #[test]
    fn reseed_skips_catalog_only_templates() {
        let store = Store::open_in_memory(384).unwrap();
        let admin = store.admin_user_id().unwrap();
        let written = reseed_user(&store, &admin, &with_catalog_only_watcher()).unwrap();
        assert_eq!(written, 2);
        assert!(store.get_bot(&admin, "watcher").unwrap().is_none());
    }

    /// A record that names a template but has no row and no `removed` flag is
    /// stale (a lost or never-written row): the next upgrade restores it.
    #[test]
    fn a_stale_record_without_the_removed_flag_restores_the_bot() {
        let store = Store::open_in_memory(384).unwrap();
        let admin = store.admin_user_id().unwrap();
        let registry = registry_with(&store, with_watcher(&["fetch_url"]));
        registry.seed(&admin).unwrap();
        // Lost row, record intact and written by an older build (no flag).
        store.delete_bot(&admin, "watcher").unwrap();
        let raw = store.fleet_offerings(&admin).unwrap().unwrap();
        assert!(!raw.contains("\"removed\":true"));
        registry.invalidate(&admin);
        assert_eq!(registry.seed(&admin).unwrap(), 1);
        assert!(store.get_bot(&admin, "watcher").unwrap().is_some());
    }

    /// An owner removal survives upgrades and restarts until the bot is added
    /// back; the flag is per user, and re-adding clears it.
    #[test]
    fn a_removed_bot_is_not_reseeded_and_removal_is_per_user() {
        let store = Store::open_in_memory(384).unwrap();
        let admin = store.admin_user_id().unwrap();
        let member = member(&store);
        let registry = registry_with(&store, with_watcher(&["fetch_url"]));
        registry.seed(&admin).unwrap();
        registry.seed(&member).unwrap();

        store.delete_bot(&admin, "watcher").unwrap();
        registry.mark_removed(&admin, "watcher").unwrap();
        // A fresh process (new registry) does not bring it back.
        let restarted = registry_with(&store, with_watcher(&["fetch_url"]));
        assert_eq!(restarted.seed(&admin).unwrap(), 0);
        assert!(store.get_bot(&admin, "watcher").unwrap().is_none());
        // The other user keeps theirs.
        assert!(store.get_bot(&member, "watcher").unwrap().is_some());
        let catalog = restarted.template_catalog(&member).unwrap();
        assert!(
            catalog
                .iter()
                .any(|entry| entry.name == "watcher" && entry.installed && entry.enabled)
        );

        // Add to my team clears the flag, so the bot is an ordinary row again.
        assert!(restarted.install_template(&admin, "watcher").unwrap());
        let raw = store.fleet_offerings(&admin).unwrap().unwrap();
        assert!(!raw.contains("\"removed\":true"));
        let again = registry_with(&store, with_watcher(&["fetch_url"]));
        assert_eq!(again.seed(&admin).unwrap(), 0);
        assert!(store.get_bot(&admin, "watcher").unwrap().is_some());
    }

    /// Records written before the flag existed deserialize with it false.
    #[test]
    fn an_old_offering_record_reads_with_removed_false() {
        let offering: BotOffering = serde_json::from_str(r#"{"tools":["a"]}"#).unwrap();
        assert!(!offering.removed);
    }

    /// Marking an unknown name removed writes nothing.
    #[test]
    fn marking_a_non_template_removed_is_a_no_op() {
        let store = Store::open_in_memory(384).unwrap();
        let admin = store.admin_user_id().unwrap();
        let registry = registry_with(&store, versioned(&[], "v1"));
        registry.seed(&admin).unwrap();
        let before = store.fleet_offerings(&admin).unwrap();
        registry.mark_removed(&admin, "my-scaffold").unwrap();
        assert_eq!(store.fleet_offerings(&admin).unwrap(), before);
    }

    #[test]
    fn the_upgrade_runs_once_until_invalidated() {
        let store = Store::open_in_memory(384).unwrap();
        let admin = store.admin_user_id().unwrap();
        let registry = registry_with(&store, versioned(&[], "v1"));
        registry.seed(&admin).unwrap();
        assert!(registry.upgraded.lock().unwrap().contains(&admin));
        registry.invalidate(&admin);
        assert!(!registry.upgraded.lock().unwrap().contains(&admin));
        assert_eq!(registry.seed(&admin).unwrap(), 0);
        assert!(registry.upgraded.lock().unwrap().contains(&admin));
    }

    #[test]
    fn partial_disk_install_still_serves_all_twenty_shipped_bots() {
        let base = tempfile::tempdir().unwrap();
        let bots_dir = base.path().join("bots");
        let prompts_dir = base.path().join("prompts");
        std::fs::create_dir_all(&bots_dir).unwrap();
        std::fs::create_dir_all(&prompts_dir).unwrap();
        let repo = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        // Simulate an upgraded server whose /etc/serabot only holds the original 5 bots.
        for name in ["main", "analyst", "maker", "legal", "watcher"] {
            std::fs::copy(
                repo.join("bots").join(format!("{name}.toml")),
                bots_dir.join(format!("{name}.toml")),
            )
            .unwrap();
            std::fs::copy(
                repo.join("prompts").join(format!("{name}.txt")),
                prompts_dir.join(format!("{name}.txt")),
            )
            .unwrap();
        }
        let config = Config {
            base_dir: base.path().canonicalize().unwrap(),
            ..Default::default()
        };
        let bots = crate::config::load_bots_with_builtin(&config, &config.fleet.bots_dir).unwrap();
        let catalog = Arc::new(SkillCatalog::load_with_builtin(&config).unwrap());
        let store = Store::open_in_memory(384).unwrap();
        let admin = store.admin_user_id().unwrap();
        let registry = FleetRegistry::new(Arc::new(config), store, bots, catalog).unwrap();
        let entries = registry.template_catalog(&admin).unwrap();
        assert_eq!(entries.len(), 22);
        assert!(entries.iter().any(|entry| entry.name == "comptable"));
        assert!(
            entries
                .iter()
                .any(|entry| entry.name == "writer" && entry.catalog_only)
        );
    }
}
