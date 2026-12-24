//! Reads and writes the copied `Session` has no method for: the overview,
//! the triage lane, mail unread, pipelines, custom routines and the automation
//! freeze. Each request runs on its own thread; the view reads the shared
//! result and asks for another frame while one is in flight.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use serabot_desktop::worker::Credentials;
use serabot_desktop::workflows::{PipelineInfo, PipelineRunInfo};
use serabot_desktop::{
    ApiClient, CustomRoutineBody, OverviewSummary, TriageFeedRecord, WaitReplyTrackerRecord,
};

pub const NOT_SIGNED_IN: &str = "You are not signed in. Sign in and try again.";

#[derive(Default)]
pub struct Data {
    pub overview: Option<OverviewSummary>,
    pub mail_unread: Option<u32>,
    pub triage: Option<TriageFeedRecord>,
    pub trackers: Vec<WaitReplyTrackerRecord>,
    pub triage_error: Option<String>,
    pub triage_notice: Option<String>,
    pub pipelines: Option<Vec<PipelineInfo>>,
    pub runs: HashMap<String, Vec<PipelineRunInfo>>,
    pub pipelines_error: Option<String>,
    /// The last action that failed, in words.
    pub error: Option<String>,
    /// Requests still on their way.
    pub busy: usize,
    /// Bumps each time a write finishes, so the page can follow up.
    pub done: u64,
    pub refresh_workflows: bool,
    /// A custom routine the server accepted: the form for it may close.
    pub saved_routine: Option<String>,
    /// Why the last custom routine was not accepted.
    pub save_error: Option<String>,
}

#[derive(Clone, Default)]
pub struct Remote(Arc<Mutex<Data>>);

impl Remote {
    pub fn lock(&self) -> MutexGuard<'_, Data> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Runs `job` off the UI thread. Without credentials nothing is sent and
    /// `apply` receives the signed-out error.
    pub fn run<T: Send + 'static>(
        &self,
        creds: Option<Arc<Credentials>>,
        job: impl FnOnce(&ApiClient) -> Result<T, String> + Send + 'static,
        apply: impl FnOnce(&mut Data, Result<T, String>) + Send + 'static,
    ) {
        let Some(creds) = creds else {
            apply(&mut self.lock(), Err(NOT_SIGNED_IN.to_owned()));
            return;
        };
        self.lock().busy += 1;
        let shared = self.clone();
        let spawned = std::thread::Builder::new()
            .name("serabot-rune-page".into())
            .spawn(move || {
                let result = ApiClient::new(creds.endpoint.clone(), creds.token.clone())
                    .map_err(|e| e.to_string())
                    .and_then(|client| job(&client));
                let mut data = shared.lock();
                data.busy = data.busy.saturating_sub(1);
                apply(&mut data, result);
            });
        if let Err(error) = spawned {
            let mut data = self.lock();
            data.busy = data.busy.saturating_sub(1);
            data.error = Some(format!("Could not start the request: {error}"));
        }
    }

    /// Keeps frames coming while a request is out.
    pub fn wake(&self, cx: &rune::Cx<crate::app::App>) {
        if self.lock().busy > 0 {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis() as i64)
                .unwrap_or(0);
            cx.wake_at_unix(now + 120);
        }
    }

    pub fn load_overview(&self, creds: Option<Arc<Credentials>>) {
        if creds.is_none() {
            return;
        }
        self.run(
            creds,
            |api| api.overview().map_err(|e| e.to_string()),
            |data, result| match result {
                Ok(overview) => data.overview = overview,
                Err(error) => data.error = Some(format!("Could not load the overview. {error}")),
            },
        );
    }

    pub fn load_mail_unread(&self, creds: Option<Arc<Credentials>>) {
        if creds.is_none() {
            return;
        }
        // A server without mail answers with an error: show no number.
        self.run(
            creds,
            |api| api.mail_unread(None, "INBOX").map_err(|e| e.to_string()),
            |data, result| data.mail_unread = result.ok(),
        );
    }

    pub fn load_triage(&self, creds: Option<Arc<Credentials>>) {
        if creds.is_none() {
            return;
        }
        self.run(
            creds,
            |api| {
                let feed = api.list_triage().map_err(|e| e.to_string())?;
                let trackers = api.list_triage_trackers().map_err(|e| e.to_string())?;
                Ok((feed, trackers))
            },
            |data, result| match result {
                Ok((feed, trackers)) => {
                    data.triage = Some(feed);
                    data.trackers = trackers;
                    data.triage_error = None;
                }
                Err(error) => data.triage_error = Some(error),
            },
        );
    }

    /// Snooze for an hour, or archive, then read the lane again.
    pub fn triage_act(&self, creds: Option<Arc<Credentials>>, id: String, snooze: bool) {
        self.lock().triage_notice = None;
        self.run(
            creds,
            move |api| {
                if snooze {
                    api.snooze_triage_item(&id, 3600)
                } else {
                    api.archive_triage_item(&id)
                }
                .map_err(|e| e.to_string())?;
                api.list_triage().map_err(|e| e.to_string())
            },
            move |data, result| match result {
                Ok(feed) => {
                    data.triage = Some(feed);
                    data.triage_error = None;
                    data.triage_notice = Some(
                        if snooze {
                            "Snoozed for 1 hour."
                        } else {
                            "Archived."
                        }
                        .to_owned(),
                    );
                }
                Err(error) => data.triage_error = Some(error),
            },
        );
    }

    /// Pause or resume every scheduled routine, then read the overview again.
    pub fn set_frozen(&self, creds: Option<Arc<Credentials>>, freeze: bool, from: &'static str) {
        self.lock().error = None;
        self.run(
            creds,
            move |api| {
                if freeze {
                    api.freeze_automation(Some(from)).map(|state| state.frozen)
                } else {
                    api.thaw_automation().map(|state| state.frozen)
                }
                .map_err(|e| e.to_string())?;
                api.overview().map_err(|e| e.to_string())
            },
            move |data, result| match result {
                Ok(overview) => {
                    data.overview = overview;
                    data.refresh_workflows = true;
                    data.done += 1;
                }
                Err(error) => {
                    let what = if freeze { "freeze" } else { "resume" };
                    data.error = Some(format!("Could not {what} automation. {error}"));
                }
            },
        );
    }

    /// Creates or changes a `custom_*` routine.
    pub fn save_routine(
        &self,
        creds: Option<Arc<Credentials>>,
        name: String,
        body: CustomRoutineBody,
    ) {
        self.lock().save_error = None;
        let target = name.clone();
        self.run(
            creds,
            move |api| {
                api.put_custom_routine(&target, &body)
                    .map(|_| ())
                    .map_err(|e| e.to_string())
            },
            move |data, result| {
                data.done += 1;
                match result {
                    Ok(()) => {
                        data.saved_routine = Some(name);
                        data.refresh_workflows = true;
                    }
                    Err(error) => {
                        data.save_error = Some(format!("Could not save the routine. {error}"));
                    }
                }
            },
        );
    }

    pub fn load_pipelines(&self, creds: Option<Arc<Credentials>>) {
        if creds.is_none() {
            return;
        }
        self.run(creds, fetch_pipelines, apply_pipelines);
    }

    pub fn run_pipeline(
        &self,
        creds: Option<Arc<Credentials>>,
        id: String,
        from_step: Option<usize>,
    ) {
        self.lock().pipelines_error = None;
        self.run(
            creds,
            move |api| {
                api.run_pipeline(&id, from_step)
                    .map_err(|e| e.to_string())?;
                fetch_pipelines(api)
            },
            apply_pipelines,
        );
    }

    pub fn delete_pipeline(&self, creds: Option<Arc<Credentials>>, id: String) {
        self.lock().pipelines_error = None;
        self.run(
            creds,
            move |api| {
                api.delete_pipeline(&id).map_err(|e| e.to_string())?;
                fetch_pipelines(api)
            },
            apply_pipelines,
        );
    }
}

type Pipelines = (Vec<PipelineInfo>, HashMap<String, Vec<PipelineRunInfo>>);

fn fetch_pipelines(api: &ApiClient) -> Result<Pipelines, String> {
    let list = api.list_pipelines().map_err(|e| e.to_string())?;
    let mut runs = HashMap::new();
    for pipeline in &list {
        // A pipeline whose history cannot be read still lists and runs.
        if let Ok(history) = api.list_pipeline_runs(&pipeline.id) {
            runs.insert(pipeline.id.clone(), history);
        }
    }
    Ok((list, runs))
}

fn apply_pipelines(data: &mut Data, result: Result<Pipelines, String>) {
    match result {
        Ok((list, runs)) => {
            data.pipelines = Some(list);
            data.runs = runs;
            data.pipelines_error = None;
        }
        Err(error) => data.pipelines_error = Some(error),
    }
}
