//! Synthetic routines, feeds, plans and pipelines.

use serabot_desktop::session::Section;
use serabot_desktop::workflows::{
    self, ActiveWorkflow, MonitoringSource, PipelineInfo, PipelineRunInfo, PipelineStepDef,
    PipelineStepLog, Routine, SourceLastRun, WorkflowPlanStep, WorkflowsSnapshot,
};

use crate::app::pages::tasks::model;
use crate::app::{App, shell};

fn routine(name: &str, label: Option<&str>, enabled: bool, paused: Option<&str>) -> Routine {
    Routine {
        name: name.into(),
        kind: "daily".into(),
        enabled,
        next_run_at: format!("{}T08:00:00Z", model::offset_iso(&model::today_iso(), 1)),
        last_run_for: Some(model::today_iso()),
        time: Some("08:00".into()),
        timezone: Some("Europe/Paris".into()),
        days: Vec::new(),
        interval_minutes: None,
        bot: None,
        label: label.map(str::to_owned),
        prompt: (name == "morning_brief")
            .then(|| "Summarize overnight mail and highlight deadlines.".to_owned()),
        paused_reason: paused.map(str::to_owned),
        consecutive_failures: if paused.is_some() { 3 } else { 0 },
    }
}

fn source(name: &str, own: bool, ok: bool, unchanged: bool) -> MonitoringSource {
    MonitoringSource {
        name: name.into(),
        kind: "rss".into(),
        enabled: true,
        url: Some(format!("https://example.invalid/{name}/feed.xml")),
        own,
        last_run: Some(SourceLastRun {
            ok,
            error: (!ok).then(|| "The feed returned status 500.".to_owned()),
            items_seen: 14,
            started_at: None,
            finished_at: None,
            not_modified: unchanged,
        }),
    }
}

pub(super) fn full(app: &mut App) {
    shell::signed_in(app, Section::Workflows);
    app.session.state.workflows = WorkflowsSnapshot {
        routines: vec![
            routine("morning_brief", Some("Morning brief"), true, None),
            routine("watch_1", None, false, Some("The feed could not be read.")),
        ],
        sources: vec![
            source("tenders", true, true, true),
            source("industry-news", false, false, false),
        ],
        active: vec![ActiveWorkflow {
            conversation_id: "conv-plan-0001".into(),
            goal: "Prepare the annual planning pack".into(),
            done: 1,
            total: 3,
            updated_at: None,
            items: [
                "Collect last year's figures",
                "Draft the summary",
                "Send for review",
            ]
            .iter()
            .enumerate()
            .map(|(i, title)| WorkflowPlanStep {
                title: (*title).to_owned(),
                done: i == 0,
            })
            .collect(),
        }],
        routines_supported: true,
        sources_supported: true,
        active_supported: true,
    };
    app.session.state.workflows_loaded = true;
    let mut data = app.ui.workflows.remote.lock();
    data.overview = Some(Default::default());
    let step = |kind: &str, summary: &str| PipelineStepDef {
        kind: kind.into(),
        summary: summary.into(),
    };
    data.pipelines = Some(vec![PipelineInfo {
        id: "p1".into(),
        name: "Weekly report".into(),
        description: "Collect, write and file the report".into(),
        steps: vec![
            step("fetch", "Read the watched feeds"),
            step("write", "Draft the summary"),
            step("deliver", "Save it to the library"),
        ],
        enabled: true,
        updated_at: String::new(),
    }]);
    let log = |index: usize, kind: &str, status: &str, error: Option<&str>| PipelineStepLog {
        index,
        kind: kind.into(),
        status: status.into(),
        started_at: String::new(),
        finished_at: None,
        error: error.map(str::to_owned),
        output_preview: (status == "ok").then(|| "14 items collected.".to_owned()),
    };
    data.runs.insert(
        "p1".into(),
        vec![PipelineRunInfo {
            id: "run-42".into(),
            pipeline_id: "p1".into(),
            status: "failed".into(),
            current_step: 1,
            started_at: None,
            finished_at: None,
            error: Some("The draft step stopped.".into()),
            steps: vec![
                log(0, "fetch", "ok", None),
                log(1, "write", "failed", Some("The model did not answer.")),
            ],
        }],
    );
}

pub(super) fn empty(app: &mut App) {
    shell::signed_in(app, Section::Workflows);
    app.session.state.workflows = workflows::WorkflowsSnapshot {
        routines_supported: true,
        sources_supported: true,
        active_supported: true,
        ..Default::default()
    };
    app.session.state.workflows_loaded = true;
}
