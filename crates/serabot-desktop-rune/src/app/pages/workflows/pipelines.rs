//! Routine pipelines: their steps, the latest run, run, re-run and delete.

use rune::{El, col, row, text};
use rune_kit::{Button, ButtonVariant, Kit, Skeleton};
use serabot_desktop::workflows::{PipelineInfo, PipelineRunInfo};

use super::{Confirm, Filter, no_match, remote, shared};
use crate::app::{App, icons, widgets};

fn run_status(k: &Kit, status: &str) -> El {
    match status {
        "ok" | "completed" => shared::status(k, &icons::CHECK, "Completed", k.c.success.fg),
        "failed" => shared::status(k, &icons::ALERT_CIRCLE, "Failed", k.c.danger.fg),
        "running" => shared::status(k, &icons::REFRESH, "Running", k.c.text_accent),
        _ => shared::status(k, &icons::CHEVRON_RIGHT, "Pending", k.c.text_muted),
    }
}

fn run(s: &mut App, id: &str, from: Option<usize>) {
    let creds = s.session.credentials.clone();
    s.ui.workflows
        .remote
        .run_pipeline(creds, id.to_owned(), from);
}

pub(super) fn section(s: &App, k: &Kit, data: &remote::Data) -> El {
    let state = &s.ui.workflows;
    let mut body = Vec::new();
    if let Some(error) = &data.pipelines_error {
        body.push(shared::error_line(
            k,
            &format!("Pipelines could not be updated. {error}"),
        ));
        body.push(shared::button(k, "Try again", |s| {
            let creds = s.session.credentials.clone();
            s.ui.workflows.remote.load_pipelines(creds);
        }));
    }
    let mut count = None;
    match &data.pipelines {
        None if data.busy > 0 => body.push(Skeleton::new().lines(4).build(k)),
        None => {}
        Some(list) if list.is_empty() => body.push(widgets::empty(
            k,
            &icons::WORKFLOWS,
            "No pipelines yet",
            "Ask a bot in Chat to chain steps into a pipeline. It appears here with its runs.",
            None,
        )),
        Some(list) => {
            let shown: Vec<&PipelineInfo> = list
                .iter()
                .filter(|p| {
                    let latest = data.runs.get(&p.id).and_then(|r| r.first());
                    let mode = match state.filter {
                        Filter::All => true,
                        Filter::Active => p.enabled,
                        Filter::Failing => latest.is_some_and(|r| r.status == "failed"),
                    };
                    mode && serabot_desktop::workflows::matches_workflow_filter(
                        &state.query.text,
                        &[&p.name, &p.description],
                    )
                })
                .collect();
            count = Some(shown.len());
            if shown.is_empty() {
                body.push(no_match(k, "pipelines"));
            }
            for pipeline in shown {
                let runs = data.runs.get(&pipeline.id);
                body.push(card(
                    s,
                    k,
                    pipeline,
                    runs.and_then(|r| r.first()),
                    data.busy > 0,
                ));
            }
        }
    }
    shared::section(k, "Pipelines", count, vec![], body)
}

fn card(
    s: &App,
    k: &Kit,
    pipeline: &PipelineInfo,
    latest: Option<&PipelineRunInfo>,
    busy: bool,
) -> El {
    let state = &s.ui.workflows;
    let id = pipeline.id.clone();
    let expanded = state.expanded.contains(&id);
    let count = pipeline.steps.len();

    let mut head = row()
        .w_full()
        .items_center()
        .gap(12.0)
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(2.0)
                .child(
                    text(pipeline.name.clone())
                        .font(k.ty.ui_medium)
                        .color(k.c.text_base)
                        .wrap(),
                )
                .child(shared::small(
                    k,
                    format!(
                        "{count} steps{}{}",
                        if pipeline.enabled { "" } else { " · disabled" },
                        if pipeline.description.is_empty() {
                            String::new()
                        } else {
                            format!(" · {}", pipeline.description)
                        }
                    ),
                )),
        );
    if let Some(latest) = latest {
        head = head.child(run_status(k, &latest.status));
    }
    let (run_id, steps_id, ask_id) = (id.clone(), id.clone(), id.clone());
    head = head
        .child(
            Button::new("Run")
                .variant(ButtonVariant::Neutral)
                .disabled(!pipeline.enabled || busy)
                .on_press(move |s: &mut App| run(s, &run_id, None))
                .build(k)
                .key(format!("run-{id}")),
        )
        .child(
            shared::ghost(k, if expanded { "Hide log" } else { "Show log" }, move |s| {
                if !s.ui.workflows.expanded.remove(&steps_id) {
                    s.ui.workflows.expanded.insert(steps_id.clone());
                }
            })
            .key(format!("steps-{id}")),
        )
        .child(
            shared::ghost(k, "Delete", move |s| {
                s.ui.workflows.confirm = Some(Confirm::Pipeline(ask_id.clone()));
            })
            .key(format!("delete-{id}")),
        );

    let mut block = col()
        .key(format!("pipeline-{id}"))
        .w_full()
        .gap(8.0)
        .py(10.0)
        .child(head);

    // The step timeline, coloured by the latest run.
    for (index, step) in pipeline.steps.iter().enumerate() {
        let status = latest
            .and_then(|r| r.steps.get(index))
            .map_or("pending", |l| l.status.as_str());
        block = block.child(
            row()
                .key(format!("timeline-{id}-{index}"))
                .w_full()
                .items_center()
                .gap(10.0)
                .px(8.0)
                .child(
                    rune::el()
                        .w(20.0)
                        .center()
                        .child(shared::faint(k, (index + 1).to_string())),
                )
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .child(
                            text(step.kind.clone())
                                .font(k.ty.small_medium)
                                .color(k.c.text_base),
                        )
                        .child(shared::small(k, step.summary.clone())),
                )
                .child(run_status(k, status)),
        );
    }

    if expanded {
        let mut log = col()
            .w_full()
            .gap(8.0)
            .padding(12.0)
            .radius(k.radius.md)
            .fill(k.c.layer_01);
        match latest {
            None => log = log.child(shared::small(k, "No runs yet.")),
            Some(run_info) => {
                log = log.child(shared::faint(k, format!("Run {}", run_info.id)));
                if let Some(error) = &run_info.error {
                    log = log.child(shared::error_line(k, error));
                }
                for entry in &run_info.steps {
                    log = log.child(
                        row()
                            .w_full()
                            .items_center()
                            .gap(8.0)
                            .child(shared::small(
                                k,
                                format!("Step {} · {}", entry.index + 1, entry.kind),
                            ))
                            .child(run_status(k, &entry.status)),
                    );
                    if let Some(preview) = &entry.output_preview {
                        log = log.child(shared::small(k, preview.clone()));
                    }
                    if let Some(error) = &entry.error {
                        log = log.child(shared::error_line(k, error));
                    }
                }
                if run_info.status == "failed" && run_info.current_step < count {
                    let from = run_info.current_step;
                    let again = id.clone();
                    log = log.child(
                        Button::new(format!("Re-run from step {}", from + 1))
                            .variant(ButtonVariant::Neutral)
                            .disabled(!pipeline.enabled || busy)
                            .on_press(move |s: &mut App| run(s, &again, Some(from)))
                            .build(k),
                    );
                }
            }
        }
        block = block.child(log);
    }

    if state.confirm == Some(Confirm::Pipeline(id.clone())) {
        let delete = id.clone();
        block = block.child(shared::notice(
            k,
            &format!("Delete pipeline {} and its run history?", pipeline.name),
            Some(
                row()
                    .gap(4.0)
                    .child(
                        Button::new("Delete pipeline")
                            .variant(ButtonVariant::Danger)
                            .on_press(move |s: &mut App| {
                                s.ui.workflows.confirm = None;
                                let creds = s.session.credentials.clone();
                                s.ui.workflows
                                    .remote
                                    .delete_pipeline(creds, delete.clone());
                            })
                            .build(k)
                            .key(format!("confirm-{id}")),
                    )
                    .child(
                        shared::ghost(k, "Cancel", |s| s.ui.workflows.confirm = None)
                            .key(format!("keep-{id}")),
                    ),
            ),
        ));
    }
    block.child(shared::divider(k))
}
