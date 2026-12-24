//! Synthetic tasks, dated around today so every group has a row.

use serabot_desktop::session::Section;
use serde_json::json;

use super::model;
use crate::app::{App, shell};

fn task(
    id: &str,
    title: &str,
    notes: &str,
    status: &str,
    due: Option<String>,
) -> serde_json::Value {
    json!({
        "id": id, "title": title, "notes": notes, "status": status, "due": due,
        "position": 0, "remote_provider": null, "remote_id": null,
        "created_at": "2026-01-01T00:00:00Z", "updated_at": "2026-01-01T00:00:00Z",
    })
}

pub(crate) fn fill(app: &mut App) {
    let today = model::today_iso();
    let day = |offset: i64| Some(model::offset_iso(&today, offset));
    app.session.state.tasks = serde_json::from_value(json!([
        task(
            "t1",
            "Send the quarterly summary",
            "Draft is in the shared folder.",
            "todo",
            day(-2)
        ),
        task("t2", "Review the supplier contract", "", "doing", day(0)),
        task(
            "t3",
            "Prepare the budget for next month",
            "Include the two new seats.",
            "todo",
            day(4)
        ),
        task("t4", "Tidy the library tags", "", "todo", None),
        task("t5", "Renew the domain", "", "done", day(-6)),
    ]))
    .unwrap_or_default();
    app.session.state.tasks_loaded = true;
    app.session.state.task_events = serde_json::from_value(json!([
        {"id": "e1", "title": "Planning call", "start": format!("{today}T09:00:00Z"),
         "end": format!("{today}T09:30:00Z"), "all_day": false, "provider": "google_calendar"},
        {"id": "e2", "title": "Team lunch", "start": model::offset_iso(&today, 2),
         "end": model::offset_iso(&today, 2), "all_day": true, "provider": "outlook_calendar"},
    ]))
    .unwrap_or_default();
}

pub(super) fn full(app: &mut App) {
    shell::signed_in(app, Section::Tasks);
    fill(app);
}

pub(super) fn empty(app: &mut App) {
    shell::signed_in(app, Section::Tasks);
    app.session.state.tasks_loaded = true;
}
