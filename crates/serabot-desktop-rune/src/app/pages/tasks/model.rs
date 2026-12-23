//! Dates, filters and grouping for tasks, as the Dioxus page computes them.

use serabot_desktop::{TaskEntry, TaskEvent};

/// The three views of the tab.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TaskView {
    #[default]
    Todo,
    Calendar,
    Kanban,
}

impl TaskView {
    pub fn label(self) -> &'static str {
        match self {
            Self::Todo => "Todo",
            Self::Calendar => "Calendar",
            Self::Kanban => "Board",
        }
    }

}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TaskStatusFilter {
    #[default]
    All,
    Todo,
    Doing,
    Done,
}

impl TaskStatusFilter {
    pub fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Todo => "To do",
            Self::Doing => "Doing",
            Self::Done => "Done",
        }
    }

    pub fn matches(self, status: &str) -> bool {
        match self {
            Self::All => true,
            Self::Todo => status == "todo",
            Self::Doing => status == "doing",
            Self::Done => status == "done",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TaskDueFilter {
    #[default]
    All,
    Overdue,
    Today,
    Upcoming,
    Anytime,
}

impl TaskDueFilter {
    pub fn label(self) -> &'static str {
        match self {
            Self::All => "Any due",
            Self::Overdue => "Overdue",
            Self::Today => "Today",
            Self::Upcoming => "Upcoming",
            Self::Anytime => "No due date",
        }
    }

    pub fn matches(self, task: &TaskEntry, today_iso: &str) -> bool {
        match self {
            Self::All => true,
            Self::Overdue => is_overdue(task.due.as_deref(), &task.status, today_iso),
            Self::Today => task
                .due
                .as_deref()
                .map(format_due_date)
                .is_some_and(|d| is_valid_iso_date(&d) && d == today_iso),
            Self::Upcoming => task
                .due
                .as_deref()
                .map(format_due_date)
                .is_some_and(|d| is_valid_iso_date(&d) && d.as_str() > today_iso),
            Self::Anytime => task
                .due
                .as_deref()
                .map(format_due_date)
                .is_none_or(|d| d.is_empty()),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TaskStats {
    pub total: usize,
    pub open: usize,
    pub todo: usize,
    pub doing: usize,
    pub done: usize,
    pub due_today: usize,
    pub overdue: usize,
    pub upcoming_events: usize,
}

impl TaskStats {
    pub fn completion_pct(self) -> usize {
        (self.done * 100).checked_div(self.total).unwrap_or(0)
    }
}

pub fn compute_stats(tasks: &[TaskEntry], events: &[TaskEvent], today_iso: &str) -> TaskStats {
    let mut stats = TaskStats {
        total: tasks.len(),
        ..Default::default()
    };
    for task in tasks {
        match task.status.as_str() {
            "todo" => {
                stats.todo += 1;
                stats.open += 1;
            }
            "doing" => {
                stats.doing += 1;
                stats.open += 1;
            }
            "done" => stats.done += 1,
            _ => {
                stats.open += 1;
            }
        }
        if task.status != "done"
            && let Some(due) = task.due.as_deref()
        {
            let formatted = format_due_date(due);
            if is_valid_iso_date(&formatted) {
                if formatted.as_str() < today_iso {
                    stats.overdue += 1;
                } else if formatted.as_str() == today_iso {
                    stats.due_today += 1;
                }
            }
        }
    }
    stats.upcoming_events = events
        .iter()
        .filter(|event| {
            let day = format_due_date(&event.start);
            is_valid_iso_date(&day) && day.as_str() >= today_iso
        })
        .count();
    stats
}

// --- tiny civil-date helpers (no extra dependency) ---------------------------

pub fn days_from_epoch(secs: u64) -> i64 {
    (secs / 86_400) as i64
}

pub fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

pub fn weekday_mon0(z: i64) -> u32 {
    ((z + 3).rem_euclid(7)) as u32
}

pub fn days_in_month(year: i64, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if (year % 4 == 0 && year % 100 != 0) || year % 400 == 0 {
                29
            } else {
                28
            }
        }
        _ => 30,
    }
}

pub fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = if month > 2 { month - 3 } else { month + 9 } as i64;
    let doy = (153 * mp + 2) / 5 + day as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

pub fn iso_date(z: i64) -> String {
    let (y, m, d) = civil_from_days(z);
    format!("{y:04}-{m:02}-{d:02}")
}

pub fn today() -> (i64, u32, u32) {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    civil_from_days(days_from_epoch(secs))
}

pub fn calendar_month_range(today_y: i64, today_m: u32, offset: i64) -> (i64, u32, String, String) {
    let total = today_y * 12 + (today_m as i64 - 1) + offset;
    let year = total.div_euclid(12);
    let month = (total.rem_euclid(12) + 1) as u32;
    let first = days_from_civil(year, month, 1);
    let next_total = year * 12 + (month as i64 - 1) + 1;
    let ny = next_total.div_euclid(12);
    let nm = (next_total.rem_euclid(12) + 1) as u32;
    let last = days_from_civil(ny, nm, 1);
    (year, month, iso_date(first), iso_date(last))
}

pub fn format_due_date(due: &str) -> String {
    let trimmed = due.trim();
    let date_prefix: String = trimmed.chars().take(10).collect();
    if is_valid_iso_date(&date_prefix) {
        date_prefix
    } else {
        trimmed.chars().take(20).collect()
    }
}

pub fn month_short_name(month: u32) -> &'static str {
    match month {
        1 => "Jan",
        2 => "Feb",
        3 => "Mar",
        4 => "Apr",
        5 => "May",
        6 => "Jun",
        7 => "Jul",
        8 => "Aug",
        9 => "Sep",
        10 => "Oct",
        11 => "Nov",
        12 => "Dec",
        _ => "",
    }
}

pub fn format_day_heading(day_iso: &str, today_iso: &str) -> String {
    if !is_valid_iso_date(day_iso) {
        return day_iso.to_owned();
    }
    let Ok(year) = day_iso[..4].parse::<i64>() else {
        return day_iso.to_owned();
    };
    let Ok(month) = day_iso[5..7].parse::<u32>() else {
        return day_iso.to_owned();
    };
    let Ok(day) = day_iso[8..10].parse::<u32>() else {
        return day_iso.to_owned();
    };
    let weekday = match weekday_mon0(days_from_civil(year, month, day)) {
        0 => "Mon",
        1 => "Tue",
        2 => "Wed",
        3 => "Thu",
        4 => "Fri",
        5 => "Sat",
        _ => "Sun",
    };
    let label = format!("{weekday}, {} {day}", month_short_name(month));
    if day_iso == today_iso {
        format!("Today \u{00b7} {label}")
    } else {
        format!("{label}, {year}")
    }
}

pub fn extract_hhmm(raw: &str) -> Option<&str> {
    let trimmed = raw.trim();
    if trimmed.len() >= 16
        && trimmed.as_bytes().get(10).copied() == Some(b'T')
        && trimmed.as_bytes().get(13).copied() == Some(b':')
    {
        let hhmm = &trimmed[11..16];
        if hhmm.bytes().enumerate().all(|(i, b)| {
            if i == 2 {
                b == b':'
            } else {
                b.is_ascii_digit()
            }
        }) {
            return Some(hhmm);
        }
    }
    None
}

pub fn format_event_time(event: &TaskEvent) -> String {
    if event.all_day {
        return "All day".to_owned();
    }
    match (extract_hhmm(&event.start), extract_hhmm(&event.end)) {
        (Some(start), Some(end)) => format!("{start} \u{2013} {end}"),
        (Some(start), None) => start.to_owned(),
        _ => format!("{} \u{2013} {}", event.start.trim(), event.end.trim()),
    }
}

pub fn event_provider_label(provider: &str) -> &'static str {
    match provider.trim() {
        "google_calendar" | "google_tasks" | "google" => "Google Calendar",
        "outlook_calendar" | "microsoft_todo" | "microsoft" => "Outlook Calendar",
        "" => "Calendar",
        _ => "Synced",
    }
}

pub fn is_valid_iso_date(raw: &str) -> bool {
    let bytes = raw.as_bytes();
    if bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
        return false;
    }
    let (Some(y), Some(m), Some(d)) = (raw.get(..4), raw.get(5..7), raw.get(8..10)) else {
        return false;
    };
    let (Ok(year), Ok(month), Ok(day)) = (y.parse::<i64>(), m.parse::<u32>(), d.parse::<u32>())
    else {
        return false;
    };
    (1..=12).contains(&month) && (1..=days_in_month(year, month)).contains(&day)
}

pub fn is_valid_due_input(raw: &str) -> bool {
    let trimmed = raw.trim();
    trimmed.is_empty() || is_valid_iso_date(trimmed)
}

pub fn is_overdue(due: Option<&str>, status: &str, today_iso: &str) -> bool {
    if status == "done" {
        return false;
    }
    let Some(due) = due else {
        return false;
    };
    let formatted = format_due_date(due);
    is_valid_iso_date(&formatted) && formatted.as_str() < today_iso
}

pub fn status_label(status: &str) -> &'static str {
    match status {
        "todo" => "To do",
        "doing" => "Doing",
        "done" => "Done",
        _ => "Task",
    }
}

pub fn source_label(remote_provider: Option<&str>) -> &'static str {
    match remote_provider {
        Some("google_tasks") | Some("google_calendar") | Some("google") => "Google Tasks",
        Some("microsoft_todo") | Some("outlook_calendar") | Some("microsoft") => "Microsoft To Do",
        Some(_) => "Synced",
        None => "Local",
    }
}

pub fn task_matches_filter(
    task: &TaskEntry,
    query: &str,
    status_filter: TaskStatusFilter,
    due_filter: TaskDueFilter,
    today_iso: &str,
) -> bool {
    if !status_filter.matches(&task.status) || !due_filter.matches(task, today_iso) {
        return false;
    }
    let needle = query.trim().to_ascii_lowercase();
    if needle.is_empty() {
        return true;
    }
    task.title.to_ascii_lowercase().contains(&needle)
        || task.notes.to_ascii_lowercase().contains(&needle)
}

#[derive(Clone, Debug, Default)]
pub struct TodoGroups {
    pub overdue_or_today: Vec<TaskEntry>,
    pub upcoming: Vec<TaskEntry>,
    pub anytime: Vec<TaskEntry>,
    pub completed: Vec<TaskEntry>,
}

pub fn group_todo_tasks(tasks: &[TaskEntry], today_iso: &str) -> TodoGroups {
    let mut groups = TodoGroups::default();
    for task in tasks {
        if task.status == "done" {
            groups.completed.push(task.clone());
            continue;
        }
        match task.due.as_deref().map(format_due_date) {
            Some(due) if is_valid_iso_date(&due) && due.as_str() <= today_iso => {
                groups.overdue_or_today.push(task.clone());
            }
            Some(due) if !due.is_empty() => {
                groups.upcoming.push(task.clone());
            }
            _ => {
                groups.anytime.push(task.clone());
            }
        }
    }
    groups
}

pub fn column_heading(status: &str) -> &'static str {
    match status {
        "todo" => "To do",
        "doing" => "Doing",
        "done" => "Done",
        _ => "Tasks",
    }
}

pub fn left_status(status: &str) -> Option<&'static str> {
    match status {
        "doing" => Some("todo"),
        "done" => Some("doing"),
        _ => None,
    }
}

pub fn right_status(status: &str) -> Option<&'static str> {
    match status {
        "todo" => Some("doing"),
        "doing" => Some("done"),
        _ => None,
    }
}


pub fn today_iso() -> String {
    let (y, m, d) = today();
    format!("{y:04}-{m:02}-{d:02}")
}

/// Days since 1970 of an ISO date; today's when it is not one.
pub fn day_number(iso: &str) -> i64 {
    let parts = |iso: &str| {
        let y = iso.get(..4)?.parse::<i64>().ok()?;
        let m = iso.get(5..7)?.parse::<u32>().ok()?;
        let d = iso.get(8..10)?.parse::<u32>().ok()?;
        Some(days_from_civil(y, m, d))
    };
    parts(iso).unwrap_or_else(|| {
        let (y, m, d) = today();
        days_from_civil(y, m, d)
    })
}

pub fn offset_iso(iso: &str, days: i64) -> String {
    iso_date(day_number(iso) + days)
}

pub fn iso_from_epoch(secs: i64) -> String {
    iso_date(secs.div_euclid(86_400))
}

/// The month `offset` months from this one: year, month, first day, next first day.
pub fn month_range(offset: i64) -> (i64, u32, String, String) {
    let (y, m, _) = today();
    calendar_month_range(y, m, offset)
}

pub fn month_name(month: u32) -> &'static str {
    [
        "",
        "January",
        "February",
        "March",
        "April",
        "May",
        "June",
        "July",
        "August",
        "September",
        "October",
        "November",
        "December",
    ][month as usize % 13]
}

pub fn event_time(event: &TaskEvent) -> String {
    format_event_time(event)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_task(id: &str, status: &str, due: Option<&str>) -> TaskEntry {
        TaskEntry {
            id: id.into(),
            title: format!("Task {id}"),
            notes: String::new(),
            status: status.into(),
            due: due.map(String::from),
            position: 0,
            remote_provider: None,
            remote_id: None,
            created_at: "2026-11-15T00:00:00Z".into(),
            updated_at: "2026-11-15T00:00:00Z".into(),
        }
    }

    fn sample_event(id: &str, start: &str, end: &str, all_day: bool, provider: &str) -> TaskEvent {
        TaskEvent {
            id: id.into(),
            title: format!("Event {id}"),
            start: start.into(),
            end: end.into(),
            all_day,
            provider: provider.into(),
        }
    }

    #[test]
    fn civil_date_round_trips() {
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(weekday_mon0(0), 3);
        assert_eq!(iso_date(0), "1970-01-01");
        assert_eq!(civil_from_days(days_from_civil(2026, 11, 8)), (2026, 11, 8));
        assert_eq!(iso_date(days_from_civil(2026, 2, 29 - 1)), "2026-02-28");
        assert_eq!(days_in_month(2026, 2), 28);
        assert_eq!(days_in_month(2028, 2), 29);
        assert_eq!(days_in_month(2026, 11), 30);
    }

    #[test]
    fn due_date_formatting_never_panics_on_short_or_multibyte_values() {
        assert_eq!(format_due_date("2026-11-15T09:00:00Z"), "2026-11-15");
        assert_eq!(format_due_date("2026-11"), "2026-11");
        assert_eq!(format_due_date("éééééé"), "éééééé");
        assert!(is_valid_due_input(""));
        assert!(is_valid_due_input("2028-02-29"));
        assert!(!is_valid_due_input("2026-02-29"));
        assert!(!is_valid_due_input("not-a-date"));
        assert!(is_overdue(
            Some("2026-11-10T10:00:00Z"),
            "todo",
            "2026-11-14"
        ));
        assert!(!is_overdue(Some("2026-11-10"), "done", "2026-11-14"));
        assert!(!is_overdue(Some("2026-11-20"), "todo", "2026-11-14"));
    }

    #[test]
    fn compute_stats_and_grouping_classify_tasks_and_events() {
        let tasks = vec![
            sample_task("1", "todo", Some("2026-11-10")),
            sample_task("2", "doing", Some("2026-11-15")),
            sample_task("3", "todo", Some("2026-11-20")),
            sample_task("4", "todo", None),
            sample_task("5", "done", Some("2026-11-10")),
        ];
        let events = vec![
            sample_event(
                "e1",
                "2026-11-14T09:00:00Z",
                "2026-11-14T10:00:00Z",
                false,
                "google_calendar",
            ),
            sample_event(
                "e2",
                "2026-11-15T09:30:00Z",
                "2026-11-15T10:30:00Z",
                false,
                "google_calendar",
            ),
            sample_event("e3", "2026-11-18", "2026-11-18", true, "outlook_calendar"),
        ];
        let stats = compute_stats(&tasks, &events, "2026-11-15");
        assert_eq!(stats.total, 5);
        assert_eq!(stats.open, 4);
        assert_eq!(stats.todo, 3);
        assert_eq!(stats.doing, 1);
        assert_eq!(stats.done, 1);
        assert_eq!(stats.due_today, 1);
        assert_eq!(stats.overdue, 1);
        assert_eq!(stats.upcoming_events, 2);
        assert_eq!(stats.completion_pct(), 20);

        let groups = group_todo_tasks(&tasks, "2026-11-15");
        assert_eq!(groups.overdue_or_today.len(), 2);
        assert_eq!(groups.upcoming.len(), 1);
        assert_eq!(groups.anytime.len(), 1);
        assert_eq!(groups.completed.len(), 1);
    }

    #[test]
    fn due_filters_and_calendar_formatters_work() {
        let overdue = sample_task("1", "todo", Some("2026-11-10"));
        let today = sample_task("2", "doing", Some("2026-11-15"));
        let upcoming = sample_task("3", "todo", Some("2026-11-20"));
        let anytime = sample_task("4", "todo", None);
        let done_old = sample_task("5", "done", Some("2026-11-10"));

        assert!(task_matches_filter(
            &overdue,
            "",
            TaskStatusFilter::All,
            TaskDueFilter::Overdue,
            "2026-11-15"
        ));
        assert!(!task_matches_filter(
            &done_old,
            "",
            TaskStatusFilter::All,
            TaskDueFilter::Overdue,
            "2026-11-15"
        ));
        assert!(task_matches_filter(
            &today,
            "",
            TaskStatusFilter::Doing,
            TaskDueFilter::Today,
            "2026-11-15"
        ));
        assert!(task_matches_filter(
            &upcoming,
            "",
            TaskStatusFilter::All,
            TaskDueFilter::Upcoming,
            "2026-11-15"
        ));
        assert!(task_matches_filter(
            &anytime,
            "",
            TaskStatusFilter::All,
            TaskDueFilter::Anytime,
            "2026-11-15"
        ));

        let timed = sample_event(
            "e1",
            "2026-11-15T09:00:00Z",
            "2026-11-15T10:30:00Z",
            false,
            "google_calendar",
        );
        let all_day = sample_event("e2", "2026-11-16", "2026-11-16", true, "outlook_calendar");
        assert_eq!(format_event_time(&timed), "09:00 \u{2013} 10:30");
        assert_eq!(format_event_time(&all_day), "All day");
        assert_eq!(event_provider_label(&timed.provider), "Google Calendar");
        assert_eq!(event_provider_label(&all_day.provider), "Outlook Calendar");
        assert_eq!(
            format_day_heading("2026-11-15", "2026-11-15"),
            "Today \u{00b7} Sun, Nov 15"
        );
        assert_eq!(
            format_day_heading("2026-11-16", "2026-11-15"),
            "Mon, Nov 16, 2026"
        );
    }
}
