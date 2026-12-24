//! Rules the Memory page applies to loaded facts: validation, facets, counts
//! and copy. No drawing here.

use std::collections::BTreeMap;
use std::time::SystemTime;

use serabot_desktop::{MemoryEntry, MemoryStatsView};

pub const MAX_MEMORY_CHARS: usize = 4_000;

/// Server filter chips: `(filter key, label)`.
pub const FILTERS: &[(&str, &str)] = &[
    ("all", "All"),
    ("saved", "Saved"),
    ("learned", "Learned"),
    ("superseded", "Superseded"),
    ("review", "To review"),
];

const DATES: &[(&str, &str)] = &[
    ("all", "Any date"),
    ("today", "Today"),
    ("7d", "Last 7 days"),
    ("30d", "Last 30 days"),
];

pub fn validate(value: &str) -> Result<(), &'static str> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err("Write something to remember first.");
    }
    if trimmed.chars().count() > MAX_MEMORY_CHARS {
        return Err("Memories are limited to 4,000 characters.");
    }
    Ok(())
}

/// `(title, detail, offer "Clear filters")`.
pub fn empty_copy(filter: &str, query: &str, facets: bool) -> (&'static str, &'static str, bool) {
    if facets {
        return (
            "No matching memories",
            "Nothing matched the selected kind, bot, or date filters. Clear filters to see everything.",
            true,
        );
    }
    if filter != "all" || !query.trim().is_empty() {
        return (
            "No matching memories",
            "Nothing matched that filter or search. Clear filters to see everything.",
            true,
        );
    }
    (
        "No memories saved yet",
        "Durable facts you add here reach the orchestrator.",
        false,
    )
}

/// Days since 1970-01-01 for a `YYYY-MM-DD...` stamp.
fn days(date: &str) -> Option<i64> {
    let s = date.trim();
    let b = s.as_bytes();
    if b.len() < 10 || b[4] != b'-' || b[7] != b'-' {
        return None;
    }
    let y: i64 = s.get(0..4)?.parse().ok()?;
    let m: i64 = s.get(5..7)?.parse().ok()?;
    let d: i64 = s.get(8..10)?.parse().ok()?;
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    let y = y - i64::from(m <= 2);
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    Some(era * 146_097 + doe - 719_468)
}

/// Today in UTC, as days since 1970-01-01.
pub fn today() -> i64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |d| (d.as_secs() / 86_400) as i64)
}

pub fn expired(memory: &MemoryEntry, today: i64) -> bool {
    memory
        .expires_at
        .as_deref()
        .and_then(days)
        .is_some_and(|d| d < today)
}

pub fn stamp(raw: &str) -> String {
    raw.chars().take(16).collect::<String>().replace('T', " ")
}

/// Client-side narrowing of the loaded facts. Empty means "all".
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Facets {
    pub kind: String,
    pub bot: String,
    pub date: String,
}

pub const GENERAL: &str = "__general__";

impl Facets {
    pub fn active(&self) -> bool {
        [&self.kind, &self.bot, &self.date]
            .iter()
            .any(|v| !v.is_empty() && *v != "all")
    }

    pub fn matches(&self, memory: &MemoryEntry, today: i64) -> bool {
        let on = |v: &str| !v.is_empty() && v != "all";
        if on(&self.kind) && !memory.kind.eq_ignore_ascii_case(&self.kind) {
            return false;
        }
        let bot = memory
            .bot
            .as_deref()
            .map(str::trim)
            .filter(|b| !b.is_empty());
        if on(&self.bot) {
            if self.bot == GENERAL {
                if bot.is_some() {
                    return false;
                }
            } else if bot != Some(self.bot.as_str()) {
                return false;
            }
        }
        if on(&self.date) {
            let Some(created) = days(&memory.created_at) else {
                return false;
            };
            let max = match self.date.as_str() {
                "today" => 0,
                "7d" => 6,
                "30d" => 29,
                _ => i64::MAX,
            };
            if today - created > max {
                return false;
            }
        }
        true
    }
}

/// `(key, label)` lists for the three facet menus.
pub struct Choices {
    pub kinds: Vec<(String, String)>,
    pub bots: Vec<(String, String)>,
    pub dates: Vec<(String, String)>,
}

pub fn facet_choices(entries: &[MemoryEntry], name: impl Fn(&str) -> String) -> Choices {
    let mut kinds: BTreeMap<&str, usize> = BTreeMap::new();
    let mut bots: BTreeMap<&str, usize> = BTreeMap::new();
    let mut general = 0;
    for entry in entries {
        let kind = entry.kind.trim();
        if !kind.is_empty() {
            *kinds.entry(kind).or_insert(0) += 1;
        }
        match entry
            .bot
            .as_deref()
            .map(str::trim)
            .filter(|b| !b.is_empty())
        {
            Some(bot) => *bots.entry(bot).or_insert(0) += 1,
            None => general += 1,
        }
    }
    let mut bot_list = vec![("all".to_owned(), "All bots".to_owned())];
    if general > 0 {
        bot_list.push((GENERAL.to_owned(), format!("Owner ({general})")));
    }
    bot_list.extend(
        bots.into_iter()
            .map(|(id, n)| (id.to_owned(), format!("{} ({n})", name(id)))),
    );
    let mut kind_list = vec![("all".to_owned(), "All kinds".to_owned())];
    kind_list.extend(
        kinds
            .into_iter()
            .map(|(kind, n)| (kind.to_owned(), format!("{kind} ({n})"))),
    );
    Choices {
        kinds: kind_list,
        bots: bot_list,
        dates: DATES
            .iter()
            .map(|(k, l)| ((*k).to_owned(), (*l).to_owned()))
            .collect(),
    }
}

pub struct Summary {
    pub active: i64,
    pub saved: i64,
    pub learned: i64,
    pub bots: usize,
    pub top_bot: String,
    pub recent: usize,
    pub pending: i64,
}

pub fn summary(stats: Option<&MemoryStatsView>, entries: &[MemoryEntry], today: i64) -> Summary {
    let count = |f: &dyn Fn(&MemoryEntry) -> bool| entries.iter().filter(|m| f(m)).count() as i64;
    let mut per_bot: BTreeMap<&str, usize> = BTreeMap::new();
    for entry in entries {
        if let Some(bot) = entry
            .bot
            .as_deref()
            .map(str::trim)
            .filter(|b| !b.is_empty())
        {
            *per_bot.entry(bot).or_insert(0) += 1;
        }
    }
    let top_bot = match per_bot.iter().max_by_key(|(_, n)| **n) {
        Some((bot, n)) => format!("Most from @{bot} ({n})"),
        None if !entries.is_empty() => "Shared across all bots".into(),
        None => "Owner-scoped across bots".into(),
    };
    Summary {
        active: stats.map_or_else(|| count(&|m| m.status != "superseded"), |s| s.active),
        saved: stats
            .and_then(|s| s.by_origin.get("explicit").copied())
            .unwrap_or_else(|| count(&|m| m.origin != "extracted")),
        learned: stats
            .and_then(|s| s.by_origin.get("extracted").copied())
            .unwrap_or_else(|| count(&|m| m.origin == "extracted")),
        bots: per_bot.len(),
        top_bot,
        recent: count(&|m| days(&m.created_at).is_some_and(|d| today - d <= 6)) as usize,
        pending: stats
            .and_then(|s| s.by_status.get("pending").copied())
            .unwrap_or_else(|| count(&|m| m.status == "pending")),
    }
}

/// The line under the title.
pub fn header(stats: Option<&MemoryStatsView>) -> String {
    let Some(stats) = stats else {
        return "Owner-scoped memory. Loading counts.".into();
    };
    let get = |map: &BTreeMap<String, i64>, key: &str| map.get(key).copied().unwrap_or(0);
    let last = stats
        .last_extraction_at
        .as_deref()
        .map_or("never".to_owned(), stamp);
    format!(
        "{} active · {} saved · {} learned · {} superseded · last learned: {last}",
        stats.active,
        get(&stats.by_origin, "explicit"),
        get(&stats.by_origin, "extracted"),
        get(&stats.by_status, "superseded"),
    )
}

pub fn sample_stats() -> MemoryStatsView {
    MemoryStatsView {
        active: 3,
        by_origin: [("explicit".to_owned(), 2), ("extracted".to_owned(), 2)].into(),
        by_status: [("superseded".to_owned(), 1), ("pending".to_owned(), 1)].into(),
        last_extraction_at: Some("2026-12-22T07:30:00Z".into()),
    }
}

pub fn sample() -> Vec<MemoryEntry> {
    let entry =
        |id: &str, kind: &str, content: &str, origin: &str, status: &str, bot: Option<&str>| {
            MemoryEntry {
                id: id.into(),
                kind: kind.into(),
                content: content.into(),
                source: "operator:desktop".into(),
                created_at: "2026-12-20T09:14:00Z".into(),
                updated_at: "2026-12-20T09:14:00Z".into(),
                origin: origin.into(),
                status: status.into(),
                bot: bot.map(str::to_owned),
                importance: 0.7,
                last_recalled_at: Some("2026-12-22T16:02:00Z".into()),
                recall_count: 4,
                scope: String::new(),
                expires_at: None,
            }
        };
    vec![
        entry(
            "m1",
            "preference",
            "Invoices go out on the first working day.",
            "explicit",
            "active",
            None,
        ),
        entry(
            "m2",
            "fact",
            "The quarterly report goes to the finance list at example.invalid, with the summary on the first page and the detail tables after it so it can be read on a phone.",
            "extracted",
            "pending",
            Some("research"),
        ),
        entry(
            "m3",
            "decision",
            "Meetings are not booked before 10:00.",
            "explicit",
            "superseded",
            Some("calendar"),
        ),
    ]
}
