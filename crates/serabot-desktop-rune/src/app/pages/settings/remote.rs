//! Reads and writes the copied `Session` has no method for. Each request runs on
//! its own thread; the view reads the shared result and asks for another frame
//! while one is in flight.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use serabot_desktop::usage_insights::BudgetEnvelope;
use serabot_desktop::worker::Credentials;
use serabot_desktop::{
    AdminGrant, ApiClient, AuditEntry, BoundaryDryRunReport, BoundaryRuleRecord, CircleUser,
    CustomToolRecord, GovernanceApplyReport, GovernanceExportCurrent, GovernanceProfileRecord,
    InvitesDirectory, PromptTemplate, PythonWorkspaceStatus, SafetyEvalCaseRecord,
    SafetyEvalSuiteReportRecord, SkillProposalRecord, TriageFeedRecord, WaitReplyTrackerRecord,
};

pub const NOT_SIGNED_IN: &str = "You are not signed in. Sign in and try again.";

/// The last answer of one area: a notice (`Ok`) or what went wrong (`Err`).
pub type Note = Result<String, String>;

#[derive(Default)]
pub struct Data {
    pub notes: HashMap<&'static str, Note>,
    /// Requests still on their way, per area.
    pub busy: HashMap<&'static str, usize>,
    /// Bumps each time a write in an area succeeds, so its form can clear.
    pub saved: HashMap<&'static str, u64>,

    pub prompts: Option<Vec<PromptTemplate>>,
    pub users: Option<Vec<CircleUser>>,
    pub invites: Option<InvitesDirectory>,
    pub provider_grants: Option<Vec<AdminGrant>>,
    /// The code of the invite just made. The server shows it once.
    pub invite_code: Option<String>,
    pub python: Option<PythonWorkspaceStatus>,
    pub custom_tools: Option<Vec<CustomToolRecord>>,
    pub tool_test: Option<String>,
    pub proposals: Option<Vec<SkillProposalRecord>>,
    pub audit: Option<Vec<AuditEntry>>,
    pub boundaries: Option<Vec<BoundaryRuleRecord>>,
    pub dry_run: Option<BoundaryDryRunReport>,
    pub evals: Option<Vec<SafetyEvalCaseRecord>>,
    pub eval_report: Option<SafetyEvalSuiteReportRecord>,
    pub triage: Option<TriageFeedRecord>,
    pub trackers: Vec<WaitReplyTrackerRecord>,
    pub budget: Option<BudgetEnvelope>,
    pub relay: Option<serde_json::Value>,
    pub governance_profiles: Option<Vec<GovernanceProfileRecord>>,
    pub governance_preview: Option<GovernanceApplyReport>,
    pub governance_exported_toml: Option<GovernanceExportCurrent>,
}

impl Data {
    pub fn is_busy(&self, area: &str) -> bool {
        self.busy.get(area).is_some_and(|n| *n > 0)
    }

    pub fn saved_count(&self, area: &str) -> u64 {
        self.saved.get(area).copied().unwrap_or(0)
    }

    pub fn ok(&mut self, area: &'static str, notice: impl Into<String>) {
        self.notes.insert(area, Ok(notice.into()));
    }

    pub fn fail(&mut self, area: &'static str, error: impl Into<String>) {
        self.notes.insert(area, Err(error.into()));
    }

    /// A write went through: say so and let the form clear.
    pub fn wrote(&mut self, area: &'static str, notice: impl Into<String>) {
        self.ok(area, notice);
        *self.saved.entry(area).or_default() += 1;
    }
}

#[derive(Clone, Default)]
pub struct Remote(Arc<Mutex<Data>>);

impl Remote {
    pub fn lock(&self) -> MutexGuard<'_, Data> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Runs `job` off the UI thread. Without credentials nothing is sent and
    /// the area shows the signed-out error. `failed` says what did not happen.
    pub fn run<T: Send + 'static>(
        &self,
        creds: Option<Arc<Credentials>>,
        area: &'static str,
        failed: &'static str,
        job: impl FnOnce(&ApiClient, &Credentials) -> Result<T, String> + Send + 'static,
        apply: impl FnOnce(&mut Data, T) + Send + 'static,
    ) {
        let Some(creds) = creds else {
            self.lock().fail(area, format!("{failed} {NOT_SIGNED_IN}"));
            return;
        };
        {
            let mut data = self.lock();
            data.notes.remove(area);
            *data.busy.entry(area).or_default() += 1;
        }
        let shared = self.clone();
        let spawned = std::thread::Builder::new()
            .name("serabot-rune-settings".into())
            .spawn(move || {
                let result = ApiClient::new(creds.endpoint.clone(), creds.token.clone())
                    .map_err(|e| e.to_string())
                    .and_then(|client| job(&client, &creds));
                let mut data = shared.lock();
                if let Some(n) = data.busy.get_mut(area) {
                    *n = n.saturating_sub(1);
                }
                match result {
                    Ok(value) => apply(&mut data, value),
                    Err(error) => data.fail(area, format!("{failed} {error}")),
                }
            });
        if spawned.is_err() {
            let mut data = self.lock();
            if let Some(n) = data.busy.get_mut(area) {
                *n = n.saturating_sub(1);
            }
            data.fail(area, format!("{failed} Try again."));
        }
    }

    pub fn any_busy(&self) -> bool {
        self.lock().busy.values().any(|n| *n > 0)
    }
}
