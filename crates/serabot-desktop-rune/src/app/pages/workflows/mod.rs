//! Workflows: multi-step plans, scheduled routines, monitoring feeds,
//! pipelines and their run history.

mod create;
mod pipelines;
mod plans;
pub mod remote;
mod routines;
pub mod shared;
mod sources;

use std::collections::{HashMap, HashSet};

use rune::{Cx, El, TextEdit, col, el, row, text};
use rune_kit::{Button, ButtonVariant, Dialog, Kit, SegmentedControl, Skeleton, TextInput};
use serabot_desktop::session::Section;
use serabot_desktop::workflows::{
    self, WorkflowGraph, WorkflowNodeKind, WorkflowStatus, WorkflowsSnapshot,
};

use crate::app::{App, Scene, icons, widgets};
use remote::Remote;

const TIMEZONE_PRESETS: [&str; 6] = [
    "UTC",
    "Europe/Paris",
    "Africa/Casablanca",
    "America/New_York",
    "Europe/London",
    "Asia/Tokyo",
];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tab {
    #[default]
    Overview,
    Routines,
    Pipelines,
    History,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Filter {
    #[default]
    All,
    Active,
    Failing,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Selected {
    Routine(String),
    Source(String),
    Plan(String),
}

/// Something waiting for a second press before it is deleted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Confirm {
    Routine(String),
    Source(String),
    Pipeline(String),
}

/// A plan's steps as pressed here, until the server says otherwise.
pub struct PlanDraft {
    pub seen: Vec<(String, bool)>,
    pub steps: Vec<(String, bool)>,
}

#[derive(Default)]
pub struct State {
    pub remote: Remote,
    pub tab: Tab,
    pub query: TextEdit,
    pub filter: Filter,
    pub selected: Option<Selected>,
    pub selected_node: Option<String>,
    pub routine_draft: Option<routines::Draft>,
    pub source_draft: Option<sources::Draft>,
    pub confirm: Option<Confirm>,
    /// The plan whose goal is being renamed.
    pub goal_edit: Option<(String, TextEdit)>,
    /// The plan a step is being added to.
    pub step_add: Option<(String, TextEdit)>,
    pub plan_drafts: HashMap<String, PlanDraft>,
    pub expanded: HashSet<String>,
    pub create: Option<create::Form>,
    /// The freeze dialog: `true` asks to pause, `false` to resume.
    pub confirm_freeze: Option<bool>,
}

fn load(s: &mut App) {
    let creds = s.session.credentials.clone();
    s.ui.workflows.remote.load_overview(creds.clone());
    s.ui.workflows.remote.load_pipelines(creds);
}

/// Follows up a write made off the UI thread.
fn follow_up(s: &mut App) {
    let (refresh, saved) = {
        let mut data = s.ui.workflows.remote.lock();
        (
            std::mem::take(&mut data.refresh_workflows),
            data.saved_routine.take(),
        )
    };
    if refresh {
        s.session.refresh_workflows();
    }
    if let Some(name) = saved {
        let state = &mut s.ui.workflows;
        state.create = None;
        state.routine_draft = None;
        state.selected = Some(Selected::Routine(name));
    }
}

/// The selection in force: the one chosen, or the first thing there is.
fn selection(state: &State, snapshot: &WorkflowsSnapshot) -> Option<Selected> {
    let valid = match &state.selected {
        Some(Selected::Routine(n)) => snapshot.routines.iter().any(|r| &r.name == n),
        Some(Selected::Source(n)) => snapshot.sources.iter().any(|s| &s.name == n),
        Some(Selected::Plan(id)) => snapshot.active.iter().any(|p| &p.conversation_id == id),
        None => false,
    };
    if valid {
        return state.selected.clone();
    }
    if let Some(r) = snapshot.routines.first() {
        Some(Selected::Routine(r.name.clone()))
    } else if let Some(p) = snapshot.active.first() {
        Some(Selected::Plan(p.conversation_id.clone()))
    } else {
        snapshot
            .sources
            .first()
            .map(|s| Selected::Source(s.name.clone()))
    }
}

fn timezone_of(snapshot: &WorkflowsSnapshot) -> String {
    snapshot
        .routines
        .iter()
        .find(|r| r.name == "morning_brief")
        .or_else(|| snapshot.routines.first())
        .and_then(|r| r.timezone.clone())
        .unwrap_or_else(|| "UTC".into())
}

pub fn view(s: &App, k: &Kit, cx: &mut Cx<App>, layer: &mut Vec<El>) -> El {
    let state = &s.ui.workflows;
    let snapshot = &s.session.state.workflows;
    let loaded = s.session.state.workflows_loaded;
    let error = s.session.state.workflows_error.as_deref();
    state.remote.wake(cx);
    let data = state.remote.lock();
    let now = workflows::now_secs();
    let history = workflows::collect_history_entries(snapshot, now);
    let tab = if history.is_empty() && state.tab == Tab::History {
        Tab::Overview
    } else {
        state.tab
    };
    let editing = state.routine_draft.is_some();

    let mut actions = row()
        .items_center()
        .gap(8.0)
        .child(shared::hook("wf-mount".into(), load));
    if data.done > 0 {
        actions = actions.child(shared::hook(format!("wf-sync-{}", data.done), follow_up));
    }
    actions = actions.child(
        rune_kit::IconButton::new(&icons::REFRESH)
            .label("Refresh workflows")
            .on_press(|s: &mut App| {
                s.session.refresh_workflows();
                load(s);
            })
            .build(k)
            .help("Refresh"),
    );
    actions = actions.child(
        Button::new("Check all feeds")
            .variant(ButtonVariant::Ghost)
            .disabled(!loaded)
            .on_press(|s: &mut App| s.session.run_all_watch_sources())
            .build(k),
    );
    if snapshot.routines.iter().any(|r| r.name == "morning_brief") {
        actions = actions.child(
            Button::new("Run brief")
                .variant(ButtonVariant::Ghost)
                .disabled(!loaded)
                .on_press(|s: &mut App| s.session.run_workflow_routine("morning_brief".into()))
                .build(k),
        );
    }
    actions = actions.child(
        Button::new("New routine")
            .variant(if editing {
                ButtonVariant::Neutral
            } else {
                ButtonVariant::Submit
            })
            .disabled(!loaded)
            .on_press(|s: &mut App| create::open(s, false))
            .build(k),
    );

    let frozen = data.overview.as_ref().is_some_and(|o| o.automation_frozen);
    let mut blocks = Vec::new();
    if let Some(message) = error {
        blocks.push(
            col()
                .w_full()
                .gap(8.0)
                .child(shared::error_line(k, message))
                .child(shared::button(k, "Try again", |s| {
                    s.session.refresh_workflows()
                })),
        );
    }
    if let Some(message) = &data.error {
        blocks.push(shared::error_line(k, message));
    }
    if frozen {
        blocks.push(shared::notice(
            k,
            "Automation is frozen. Scheduled routines will not run until you resume.",
            Some(shared::button(k, "Resume automation", |s| {
                s.ui.workflows.confirm_freeze = Some(false);
            })),
        ));
    }

    let mut menus = Vec::new();
    if !loaded && error.is_none() {
        blocks.push(
            col()
                .w_full()
                .gap(16.0)
                .role("status")
                .label("Loading workflows")
                .child(Skeleton::new().height(20.0).width(360.0).build(k))
                .child(Skeleton::new().height(96.0).build(k))
                .child(Skeleton::new().lines(6).build(k)),
        );
    } else {
        blocks.push(stats(k, snapshot, now));
        blocks.push(toolbar(k, state, snapshot, &data, tab, history.len()));
        let selected = selection(state, snapshot);
        match tab {
            Tab::Overview => {
                if let Some(graph) = graph(snapshot, selected.as_ref()) {
                    blocks.push(canvas(k, state, &graph, selected.clone()));
                }
                blocks.push(plans::section(s, k, selected.as_ref()));
                blocks.push(routines::section(
                    s,
                    k,
                    selected.as_ref(),
                    Some(frozen),
                    &data,
                    &mut menus,
                ));
                blocks.push(sources::section(s, k, selected.as_ref()));
            }
            Tab::Routines => blocks.push(routines::section(
                s,
                k,
                selected.as_ref(),
                None,
                &data,
                &mut menus,
            )),
            Tab::Pipelines => blocks.push(pipelines::section(s, k, &data)),
            Tab::History => blocks.push(history_block(k, state, &history)),
        }
    }

    if let Some(form) = &state.create {
        create::dialog(s, k, form, &data, layer);
    }
    if let Some(freeze) = state.confirm_freeze {
        freeze_dialog(k, freeze, layer);
    }
    layer.extend(menus);
    widgets::page_with(
        k,
        "Workflows",
        "Routines, feeds, plans and pipelines running across your bots.",
        Some(actions),
        blocks,
    )
}

fn freeze_dialog(k: &Kit, freeze: bool, layer: &mut Vec<El>) {
    let (title, description, confirm) = if freeze {
        (
            "Freeze all automation?",
            "No scheduled routine runs until you resume.",
            "Freeze all",
        )
    } else {
        (
            "Resume automation?",
            "Scheduled routines run again on their schedules.",
            "Resume automation",
        )
    };
    Dialog::new("wf-freeze", title)
        .description(description)
        .width(420.0)
        .fit()
        .open(true)
        .on_close(|s: &mut App| s.ui.workflows.confirm_freeze = None)
        .child(shared::footer(vec![
            shared::ghost(k, "Cancel", |s| s.ui.workflows.confirm_freeze = None),
            Button::new(confirm)
                .variant(ButtonVariant::Submit)
                .on_press(move |s: &mut App| {
                    s.ui.workflows.confirm_freeze = None;
                    let creds = s.session.credentials.clone();
                    s.ui.workflows.remote.set_frozen(
                        creds,
                        freeze,
                        "Emergency pause from Workflows",
                    );
                })
                .build(k)
                .key("freeze-confirm"),
        ]))
        .build(k, layer);
}

fn stats(k: &Kit, snapshot: &WorkflowsSnapshot, now: i64) -> El {
    let o = workflows::compute_overview_stats(snapshot, now);
    shared::small(
        k,
        format!(
            "{} of {} routines active · next run {} {} · {} failing sources, {} of {} healthy · {} active plans · time zone {}",
            o.active_routines,
            o.total_routines,
            o.next_run_relative,
            o.next_run_target,
            o.failing_sources,
            o.healthy_sources,
            o.total_sources,
            o.active_plans,
            timezone_of(snapshot),
        ),
    )
}

fn toolbar(
    k: &Kit,
    state: &State,
    snapshot: &WorkflowsSnapshot,
    data: &remote::Data,
    tab: Tab,
    history: usize,
) -> El {
    let mut tabs = vec![
        (Tab::Overview, "Workflows".to_owned()),
        (
            Tab::Routines,
            format!("Routines ({})", snapshot.routines.len()),
        ),
        (
            Tab::Pipelines,
            match &data.pipelines {
                Some(list) => format!("Pipelines ({})", list.len()),
                None => "Pipelines".to_owned(),
            },
        ),
    ];
    if history > 0 {
        tabs.push((Tab::History, format!("History ({history})")));
    }
    let labels: Vec<String> = tabs.iter().map(|(_, l)| l.clone()).collect();
    let values: Vec<Tab> = tabs.iter().map(|(t, _)| *t).collect();
    let selected = values.iter().position(|t| *t == tab);
    let filters = [Filter::All, Filter::Active, Filter::Failing];
    row()
        .w_full()
        .flex_wrap()
        .items_center()
        .gap(8.0)
        .child(
            SegmentedControl::new(&labels, selected)
                .key("wf-tabs")
                .label("Workflows section")
                .fit()
                .on_pick(move |s: &mut App, i, _| s.ui.workflows.tab = values[i])
                .build(k),
        )
        .child(
            SegmentedControl::new(
                &["All", "Active", "Failing"],
                filters.iter().position(|f| *f == state.filter),
            )
            .key("wf-filter")
            .label("Filter by state")
            .fit()
            .on_pick(move |s: &mut App, i, _| s.ui.workflows.filter = filters[i])
            .build(k),
        )
        .child(
            TextInput::new(&state.query)
                .placeholder("Filter routines, feeds or plans")
                .label("Filter workflows")
                .width(Some(240.0))
                .on_edit(|s: &mut App| &mut s.ui.workflows.query)
                .build(k)
                .key("wf-query"),
        )
}

fn graph(snapshot: &WorkflowsSnapshot, selected: Option<&Selected>) -> Option<WorkflowGraph> {
    match selected? {
        Selected::Routine(name) => {
            snapshot.routines.iter().find(|r| &r.name == name).map(|r| {
                workflows::build_routine_graph(r, &snapshot.sources, &timezone_of(snapshot))
            })
        }
        Selected::Source(name) => snapshot
            .sources
            .iter()
            .find(|s| &s.name == name)
            .map(workflows::build_source_graph),
        Selected::Plan(id) => snapshot
            .active
            .iter()
            .find(|p| &p.conversation_id == id)
            .map(workflows::build_plan_graph),
    }
}

fn node_icon(kind: WorkflowNodeKind) -> &'static rune::Icon {
    match kind {
        WorkflowNodeKind::Trigger => &icons::WORKFLOWS,
        WorkflowNodeKind::Source => &icons::GLOBE,
        WorkflowNodeKind::Bot => &icons::ROBOT,
        WorkflowNodeKind::Gate => &icons::SHIELD,
        WorkflowNodeKind::Output => &icons::SEND,
        WorkflowNodeKind::Step => &icons::CHEVRON_RIGHT,
    }
}

/// What pressing a node of the flow does.
fn press_node(s: &mut App, selected: Option<&Selected>, node: &str) {
    s.ui.workflows.selected_node = Some(node.to_owned());
    match selected {
        Some(Selected::Routine(name)) if node == "trigger" || node == "bot" => {
            routines::edit(s, name);
        }
        Some(Selected::Source(name)) if node == "source" => sources::edit(s, name),
        Some(Selected::Plan(id)) => {
            let index = node
                .strip_prefix("step-")
                .and_then(|n| n.parse::<usize>().ok())
                .and_then(|one_based| one_based.checked_sub(1));
            if let Some(index) = index {
                plans::toggle(s, id, index);
            }
        }
        _ => {}
    }
}

/// The selected item as a left to right chain of steps.
fn canvas(k: &Kit, state: &State, graph: &WorkflowGraph, selected: Option<Selected>) -> El {
    let mut flow = row()
        .w_full()
        .flex_wrap()
        .items_center()
        .gap(6.0)
        .label("Flow of the selected workflow");
    let count = graph.nodes.len();
    for (index, node) in graph.nodes.iter().enumerate() {
        let on = state.selected_node.as_deref() == Some(node.id.as_str());
        let id = node.id.clone();
        let selected = selected.clone();
        flow = flow.child(
            col()
                .key(format!("node-{}", node.id))
                .role("button")
                .label(format!(
                    "{}: {}, {}",
                    node.kind.label(),
                    node.title,
                    node.status.label()
                ))
                .focusable(true)
                .a11y_selected(on)
                .w(176.0)
                .gap(4.0)
                .padding(10.0)
                .radius(k.radius.md)
                .fill(if on { k.c.layer_02 } else { k.c.layer_01 })
                .border(1.0, if on { k.c.text_accent } else { k.c.border_weak })
                .hover_fill(k.c.hover)
                .on_press(move |s: &mut App| press_node(s, selected.as_ref(), &id))
                .child(
                    row()
                        .w_full()
                        .items_center()
                        .gap(4.0)
                        .child(rune::icon(node_icon(node.kind), 14.0).color(k.c.icon_muted))
                        .child(shared::faint(
                            k,
                            format!("{} · {}", node.kind.label(), node.status.label()),
                        )),
                )
                .child(
                    text(node.title.clone())
                        .font(k.ty.ui_medium)
                        .color(k.c.text_base)
                        .truncate()
                        .w_full(),
                )
                .child(
                    text(node.subtitle.clone())
                        .font(k.ty.small)
                        .color(k.c.text_muted)
                        .truncate()
                        .w_full(),
                )
                .child(shared::faint(k, node.badge.clone())),
        );
        if index + 1 < count {
            flow = flow.child(rune::icon(&icons::CHEVRON_RIGHT, 14.0).color(k.c.icon_muted));
        }
    }
    let status = if graph.active {
        status_pill(k, WorkflowStatus::Active)
    } else {
        status_pill(k, WorkflowStatus::Paused)
    };
    col()
        .w_full()
        .gap(8.0)
        .child(
            row()
                .w_full()
                .items_center()
                .gap(12.0)
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .child(widgets::section_title(k, &graph.title))
                        .child(shared::small(k, graph.subtitle.clone())),
                )
                .child(status),
        )
        .child(flow)
        .child(shared::divider(k))
}

/// A workflow's state with its icon and word.
pub(super) fn status_pill(k: &Kit, status: WorkflowStatus) -> El {
    let (glyph, color) = match status {
        WorkflowStatus::Active => (&icons::CHECK, k.c.success.fg),
        WorkflowStatus::Complete => (&icons::CHECK, k.c.text_accent),
        WorkflowStatus::Paused => (&icons::STOP, k.c.text_muted),
        WorkflowStatus::Failed => (&icons::ALERT_CIRCLE, k.c.danger.fg),
    };
    shared::status(k, glyph, status.label(), color)
}

/// The letter tile of the bot that does the work.
pub(super) fn avatar(k: &Kit, letter: String, name: &str) -> El {
    el().w(32.0)
        .h(32.0)
        .radius(9.0)
        .fill(k.c.layer_02)
        .center()
        .label(name.to_owned())
        .child(text(letter).font(k.ty.ui_medium).color(k.c.text_base))
}

fn history_block(k: &Kit, state: &State, history: &[workflows::WorkflowHistoryEntry]) -> El {
    let rows: Vec<El> = history
        .iter()
        .filter(|h| {
            let mode = match state.filter {
                Filter::All => true,
                Filter::Active => h.status != WorkflowStatus::Paused,
                Filter::Failing => h.status == WorkflowStatus::Failed,
            };
            mode && workflows::matches_workflow_filter(
                &state.query.text,
                &[&h.title, h.kind_label, &h.summary],
            )
        })
        .map(|h| {
            col()
                .key(format!("history-{}", h.id))
                .w_full()
                .child(
                    row()
                        .w_full()
                        .items_center()
                        .gap(12.0)
                        .py(8.0)
                        .child(
                            col()
                                .grow(1.0)
                                .min_w(0.0)
                                .gap(2.0)
                                .child(
                                    text(format!("{} · {}", h.kind_label, h.title))
                                        .font(k.ty.ui_medium)
                                        .color(k.c.text_base)
                                        .wrap(),
                                )
                                .child(shared::small(k, h.summary.clone())),
                        )
                        .child(shared::faint(k, h.when_label.clone()))
                        .child(status_pill(k, h.status)),
                )
                .child(shared::divider(k))
        })
        .collect();
    let count = rows.len();
    let body = if rows.is_empty() {
        vec![widgets::empty(
            k,
            &icons::HISTORY,
            "No matching history",
            "Clear the filter, or run a routine or a feed check.",
            None,
        )]
    } else {
        vec![col().w_full().children(rows)]
    };
    shared::section(k, "Recent runs and checks", Some(count), vec![], body)
}

pub(super) fn no_match(k: &Kit, what: &str) -> El {
    widgets::empty(
        k,
        &icons::SEARCH,
        &format!("No {what} match"),
        "Clear the search or switch the state filter.",
        Some(shared::button(k, "Clear filters", |s| {
            s.ui.workflows.query.clear();
            s.ui.workflows.filter = Filter::All;
        })),
    )
}

/// Opens the Workflows page's item in the flow preview.
pub(super) fn select(s: &mut App, selected: Selected) {
    let state = &mut s.ui.workflows;
    state.selected_node = None;
    state.selected = Some(selected);
    state.tab = Tab::Overview;
}

pub(super) fn open_chat(s: &mut App, conversation: &str) {
    s.session.open_conversation(conversation.to_owned());
    s.session.open_section(Section::Chat);
}

pub const SCENES: &[Scene] = &[
    ("workflows", |app| scenes::full(app)),
    ("workflows-empty", |app| scenes::empty(app)),
    ("workflows-loading", |app| {
        crate::app::shell::signed_in(app, Section::Workflows);
    }),
    ("workflows-failed", |app| {
        scenes::empty(app);
        app.session.state.workflows_error =
            Some("Workflows could not be loaded. Check the connection and try again.".into());
    }),
    ("workflows-routines", |app| {
        scenes::full(app);
        app.ui.workflows.tab = Tab::Routines;
    }),
    ("workflows-pipelines", |app| {
        scenes::full(app);
        app.ui.workflows.tab = Tab::Pipelines;
        app.ui.workflows.expanded.insert("p1".into());
    }),
    ("workflows-history", |app| {
        scenes::full(app);
        app.ui.workflows.tab = Tab::History;
    }),
    ("workflows-edit", |app| {
        scenes::full(app);
        app.ui.workflows.tab = Tab::Routines;
        routines::edit(app, "morning_brief");
    }),
    ("workflows-create", |app| {
        scenes::full(app);
        create::open(app, false);
    }),
];

mod scenes;
#[cfg(test)]
mod tests;
