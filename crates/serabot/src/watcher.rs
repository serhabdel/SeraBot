//! Source monitoring and opportunity extraction.
//!
//! Each watched source is fetched through [`SafeFetcher`], parsed into a small
//! bounded set of items, and upserted into the acting user's `opportunities`
//! and `deadlines` using a stable SHA-256 key. A run is always recorded in
//! that user's `source_runs`, including failures, so the morning brief can
//! warn about broken sources.
//!
//! Every row belongs to the acting user (phase 2 scoping): the watch runs of
//! one user never see or touch another user's opportunities.
//!
//! `last_seen` is bumped only for new or changed items. That keeps the brief's
//! "changed" window meaningful: merely re-observing identical content does not
//! make an old item look new again.

use std::collections::HashSet;
use std::io::Cursor;
use std::time::Duration;

use chrono::{
    DateTime, MappedLocalTime, NaiveDate, NaiveDateTime, NaiveTime, SecondsFormat, TimeZone, Utc,
};
use chrono_tz::Tz;
use reqwest::Url;
use rusqlite::{OptionalExtension, params};
use scraper::{ElementRef, Html, Selector};
use serde::Serialize;
use serde_json::json;
use unicode_normalization::UnicodeNormalization;
use unicode_normalization::char::is_combining_mark;

use crate::config::{Config, SourceConfig};
use crate::domain::{new_id, utc_now};
use crate::error::{Result, SeraError};
use crate::fetch::{ConditionalHeaders, ConditionalPage, SafeFetcher};
use crate::store::Store;
use crate::util::{redact_url_queries, sha256_hex, truncate_chars};

/// Default item bound used by [`watch_all`].
pub const DEFAULT_MAX_ITEMS: usize = 200;

const MAX_SUMMARY_CHARS: usize = 800;
const MAX_EVIDENCE_CHARS: usize = 500;
const MAX_WARNINGS: usize = 50;
const MAX_ERROR_CHARS: usize = 1000;

/// Outcome of watching one source.
#[derive(Debug, Clone, Default, Serialize)]
pub struct WatchReport {
    pub source: String,
    /// Items first observed during this run.
    pub new: usize,
    /// Existing items whose title, summary, URL, status or deadline changed.
    pub changed: usize,
    /// Malformed items that were ignored, or one for a failed source run.
    pub failed: usize,
    /// Items extracted from the page (including malformed ones).
    pub items_seen: usize,
    /// False when the fetch or parse of the source itself failed.
    pub ok: bool,
    /// True when the origin responded HTTP 304 Not Modified (`0.75.3`).
    pub not_modified: bool,
    /// Non-fatal parse problems and the fatal source error, if any.
    pub warnings: Vec<String>,
}

impl WatchReport {
    fn warn(&mut self, message: impl Into<String>) {
        if self.warnings.len() < MAX_WARNINGS {
            self.warnings.push(message.into());
        }
    }
}

#[derive(Debug)]
struct RawItem {
    title: String,
    link: Option<String>,
    date_text: Option<String>,
    summary: String,
}

#[derive(Debug)]
struct ExistingOpportunity {
    id: String,
    title: String,
    summary: String,
    url: Option<String>,
    status: String,
}

#[derive(Debug)]
struct CurrentDeadline {
    due_date: String,
    due_time: Option<String>,
    precision: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ParsedDeadline {
    due_date: String,
    due_time: Option<String>,
    precision: String,
    source_text: String,
}

/// Watch every enabled source in order for the acting user. A failure of one
/// source is recorded in its [`WatchReport`] and never stops the remaining
/// sources.
pub async fn watch_all(
    store: &Store,
    user_id: &str,
    fetcher: &SafeFetcher,
    sources: &[SourceConfig],
    config: &Config,
) -> Result<Vec<WatchReport>> {
    let stagger = if cfg!(test) {
        Duration::ZERO
    } else {
        Duration::from_secs(config.schedule.source_stagger_secs.min(120))
    };
    watch_all_with_stagger(
        store,
        user_id,
        fetcher,
        sources,
        &config.schedule.timezone,
        stagger,
    )
    .await
}

/// Watch every enabled source in order with an explicit inter-source stagger delay (`0.75.3`).
pub async fn watch_all_with_stagger(
    store: &Store,
    user_id: &str,
    fetcher: &SafeFetcher,
    sources: &[SourceConfig],
    timezone: &str,
    stagger: Duration,
) -> Result<Vec<WatchReport>> {
    let enabled: Vec<&SourceConfig> = sources.iter().filter(|source| source.enabled).collect();
    let mut reports = Vec::with_capacity(enabled.len());
    for (index, source) in enabled.iter().enumerate() {
        if index > 0 && !stagger.is_zero() {
            tokio::time::sleep(stagger).await;
        }
        match watch_source(store, user_id, fetcher, source, timezone, DEFAULT_MAX_ITEMS).await {
            Ok(report) => reports.push(report),
            Err(error) => {
                let mut report = WatchReport {
                    source: source.name.clone(),
                    failed: 1,
                    ..WatchReport::default()
                };
                report.warn(format!("cannot watch source: {error}"));
                reports.push(report);
            }
        }
    }
    Ok(reports)
}

/// Attempts for one source page, the first included.
const FETCH_ATTEMPTS: u32 = 3;

/// Wait before the first retry of a source page; each later retry waits twice as long.
const FETCH_RETRY_BASE: Duration = Duration::from_millis(500);

/// Statuses that often clear on their own: rate limiting and upstream overload.
fn transient_status(status: u16) -> bool {
    matches!(status, 429 | 500 | 502 | 503 | 504)
}

/// Fetch a source page conditionally, retrying transient HTTP statuses with
/// exponential backoff (`0.75.3`).
async fn fetch_source_page_conditional(
    fetcher: &SafeFetcher,
    url: &str,
    conditional: &ConditionalHeaders,
) -> Result<(ConditionalPage, u32)> {
    let mut attempt = 1;
    loop {
        let fetched = fetcher.fetch_conditional(url, conditional).await?;
        if !transient_status(fetched.page.status) || attempt >= FETCH_ATTEMPTS {
            return Ok((fetched, attempt));
        }
        tokio::time::sleep(FETCH_RETRY_BASE * 2u32.pow(attempt - 1)).await;
        attempt += 1;
    }
}

#[cfg(test)]
async fn fetch_source_page(
    fetcher: &SafeFetcher,
    url: &str,
) -> Result<(crate::fetch::FetchedPage, u32)> {
    let (res, attempts) =
        fetch_source_page_conditional(fetcher, url, &ConditionalHeaders::default()).await?;
    Ok((res.page, attempts))
}

/// Fetch, parse and persist a single source for the acting user.
///
/// Source-level fetch/parse failures are recorded with `ok = 0` in the acting
/// user's `source_runs` and reported via [`WatchReport::ok`] / `failed`; only
/// database failures (or an invalid configured timezone) are returned as
/// `Err`.
pub async fn watch_source(
    store: &Store,
    user_id: &str,
    fetcher: &SafeFetcher,
    source: &SourceConfig,
    timezone: &str,
    max_items: usize,
) -> Result<WatchReport> {
    let tz: Tz = timezone
        .parse()
        .map_err(|_| SeraError::Config(format!("invalid schedule timezone: {timezone}")))?;

    let run_id = new_id();
    let started_at = utc_now();
    {
        let connection = store.connection()?;
        connection.execute(
            "INSERT INTO source_runs(id, source, started_at, ok, items_seen, user_id)
             VALUES (?1, ?2, ?3, 0, 0, ?4)",
            params![run_id, source.name, utc_string(started_at), user_id],
        )?;
    }

    let mut report = WatchReport {
        source: source.name.clone(),
        ..WatchReport::default()
    };

    let cached_headers = store
        .get_source_http_cache(user_id, &source.name)?
        .map(|entry| ConditionalHeaders {
            etag: entry.etag,
            last_modified: entry.last_modified,
        })
        .unwrap_or_default();

    let (fetched, attempts) =
        match fetch_source_page_conditional(fetcher, &source.url, &cached_headers).await {
            Ok(result) => result,
            Err(error) => {
                let message = redact_url_queries(&format!("fetch failed: {error}"));
                finish_source_run(store, user_id, &run_id, false, 0, Some(&message), false)?;
                report.failed = 1;
                report.warn(message);
                return Ok(report);
            }
        };

    if fetched.not_modified {
        if fetched.etag.is_some() || fetched.last_modified.is_some() {
            let _ = store.put_source_http_cache(
                user_id,
                &source.name,
                fetched.etag.as_deref(),
                fetched.last_modified.as_deref(),
            );
        }
        finish_source_run(store, user_id, &run_id, true, 0, None, true)?;
        report.ok = true;
        report.not_modified = true;
        return Ok(report);
    }

    let page = fetched.page;
    if !(200..300).contains(&page.status) {
        let message = if attempts > 1 {
            format!(
                "unexpected HTTP status {} after {attempts} attempts",
                page.status
            )
        } else {
            format!("unexpected HTTP status {}", page.status)
        };
        finish_source_run(store, user_id, &run_id, false, 0, Some(&message), false)?;
        report.failed = 1;
        report.warn(message);
        return Ok(report);
    }

    let raw_items = match source.kind.as_str() {
        "rss" => parse_rss(&page.body, max_items),
        "html" => parse_html(&page.body, source, max_items),
        other => Err(SeraError::Config(format!(
            "source {}: unsupported kind {other}",
            source.name
        ))),
    };
    let raw_items = match raw_items {
        Ok(items) => items,
        Err(error) => {
            let message = redact_url_queries(&format!("parse failed: {error}"));
            finish_source_run(store, user_id, &run_id, false, 0, Some(&message), false)?;
            report.failed = 1;
            report.warn(message);
            return Ok(report);
        }
    };

    report.items_seen = raw_items.len();
    let base = match Url::parse(&page.final_url) {
        Ok(url) => url,
        Err(error) => {
            let message =
                redact_url_queries(&format!("invalid final URL {}: {error}", page.final_url));
            finish_source_run(store, user_id, &run_id, false, 0, Some(&message), false)?;
            report.failed = 1;
            report.warn(message);
            return Ok(report);
        }
    };

    let mut seen = HashSet::new();
    for item in raw_items.into_iter().take(max_items) {
        ingest_item(
            store,
            user_id,
            source,
            tz,
            &base,
            item,
            &mut seen,
            &mut report,
        )?;
    }

    if fetched.etag.is_some() || fetched.last_modified.is_some() {
        let _ = store.put_source_http_cache(
            user_id,
            &source.name,
            fetched.etag.as_deref(),
            fetched.last_modified.as_deref(),
        );
    }
    finish_source_run(
        store,
        user_id,
        &run_id,
        true,
        report.items_seen,
        None,
        false,
    )?;
    report.ok = true;
    Ok(report)
}

#[allow(clippy::too_many_arguments)]
fn ingest_item(
    store: &Store,
    user_id: &str,
    source: &SourceConfig,
    tz: Tz,
    base: &Url,
    item: RawItem,
    seen: &mut HashSet<String>,
    report: &mut WatchReport,
) -> Result<()> {
    let title = truncate_chars(&normalize_ws(&item.title), 500);
    if title.is_empty() {
        report.failed += 1;
        report.warn(format!(
            "ignored an item without a title from {}",
            source.name
        ));
        return Ok(());
    }

    let link = item
        .link
        .as_deref()
        .and_then(|href| resolve_link(base, href));
    if item.link.is_some() && link.is_none() {
        report.warn(format!("ignored an invalid link for item {title:?}"));
    }

    let external_id = match &link {
        Some(link) => sha256_hex(link.as_bytes()),
        None => sha256_hex(normalized_key(&title).as_bytes()),
    };
    if !seen.insert(external_id.clone()) {
        report.warn(format!("ignored a duplicate item {title:?}"));
        return Ok(());
    }

    let summary = truncate_chars(&normalize_ws(&item.summary), MAX_SUMMARY_CHARS);
    let date_text = item
        .date_text
        .as_deref()
        .map(normalize_ws)
        .filter(|text| !text.is_empty());
    let parsed_deadline = date_text
        .as_deref()
        .and_then(|text| parse_deadline(text, tz));
    if date_text.is_some() && parsed_deadline.is_none() {
        report.warn(format!(
            "could not parse deadline {:?} for item {title:?}",
            truncate_chars(date_text.as_deref().unwrap_or_default(), 120)
        ));
    }

    let withdrawn = looks_withdrawn(&title);
    let parsed_deadline = if withdrawn { None } else { parsed_deadline };

    let connection = store.connection()?;
    let existing: Option<ExistingOpportunity> = connection
        .query_row(
            "SELECT id, title, summary, url, status
             FROM opportunities WHERE source = ?1 AND external_id = ?2 AND user_id = ?3",
            params![source.name, external_id, user_id],
            |row| {
                Ok(ExistingOpportunity {
                    id: row.get(0)?,
                    title: row.get(1)?,
                    summary: row.get(2)?,
                    url: row.get(3)?,
                    status: row.get(4)?,
                })
            },
        )
        .optional()?;

    let observed_at = utc_string(utc_now());
    let evidence = json!({
        "url": link,
        "observed_at": observed_at,
        "item": truncate_chars(if summary.is_empty() { &title } else { &summary }, MAX_EVIDENCE_CHARS),
    })
    .to_string();

    let Some(existing) = existing else {
        let opportunity_id = new_id();
        let status = if withdrawn { "withdrawn" } else { "open" };
        connection.execute(
            "INSERT INTO opportunities(
                id, source, external_id, title, summary, url, status, evidence,
                revision, first_seen, last_seen, user_id
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 1, ?9, ?9, ?10)",
            params![
                opportunity_id,
                source.name,
                external_id,
                title,
                summary,
                link,
                status,
                evidence,
                observed_at,
                user_id
            ],
        )?;
        if let Some(deadline) = &parsed_deadline {
            insert_deadline(
                &connection,
                user_id,
                &opportunity_id,
                deadline,
                tz,
                &observed_at,
            )?;
        }
        report.new += 1;
        return Ok(());
    };

    let previous_deadline = active_deadline(&connection, user_id, &existing.id)?;
    let deadline_changed = match (&parsed_deadline, &previous_deadline) {
        (Some(new), Some(old)) => {
            new.due_date != old.due_date
                || new.due_time != old.due_time
                || new.precision != old.precision
        }
        (Some(_), None) => true,
        (None, _) => false,
    };
    let status = if withdrawn {
        "withdrawn"
    } else if existing.status == "withdrawn" {
        "open"
    } else {
        existing.status.as_str()
    };
    let changed = existing.title != title
        || existing.summary != summary
        || existing.url != link
        || existing.status != status
        || deadline_changed;

    if !changed {
        return Ok(());
    }

    connection.execute(
        "UPDATE opportunities
         SET title = ?1, summary = ?2, url = ?3, status = ?4, evidence = ?5,
             revision = revision + 1, last_seen = ?6
         WHERE id = ?7 AND user_id = ?8",
        params![
            title,
            summary,
            link,
            status,
            evidence,
            observed_at,
            existing.id,
            user_id
        ],
    )?;

    if withdrawn {
        supersede_deadlines(&connection, user_id, &existing.id)?;
    } else if deadline_changed {
        supersede_deadlines(&connection, user_id, &existing.id)?;
        if let Some(deadline) = &parsed_deadline {
            insert_deadline(
                &connection,
                user_id,
                &existing.id,
                deadline,
                tz,
                &observed_at,
            )?;
        }
    }

    report.changed += 1;
    Ok(())
}

fn active_deadline(
    connection: &rusqlite::Connection,
    user_id: &str,
    opportunity_id: &str,
) -> Result<Option<CurrentDeadline>> {
    Ok(connection
        .query_row(
            "SELECT due_date, due_time, precision
             FROM deadlines
             WHERE opportunity_id = ?1 AND user_id = ?2 AND status <> 'superseded'
             ORDER BY observed_at DESC LIMIT 1",
            params![opportunity_id, user_id],
            |row| {
                Ok(CurrentDeadline {
                    due_date: row.get(0)?,
                    due_time: row.get(1)?,
                    precision: row.get(2)?,
                })
            },
        )
        .optional()?)
}

fn insert_deadline(
    connection: &rusqlite::Connection,
    user_id: &str,
    opportunity_id: &str,
    deadline: &ParsedDeadline,
    tz: Tz,
    observed_at: &str,
) -> Result<()> {
    connection.execute(
        "INSERT INTO deadlines(
            id, opportunity_id, due_date, due_time, timezone, precision,
            source_text, status, observed_at, user_id
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 'upcoming', ?8, ?9)",
        params![
            new_id(),
            opportunity_id,
            deadline.due_date,
            deadline.due_time,
            tz.name(),
            deadline.precision,
            deadline.source_text,
            observed_at,
            user_id
        ],
    )?;
    Ok(())
}

fn supersede_deadlines(
    connection: &rusqlite::Connection,
    user_id: &str,
    opportunity_id: &str,
) -> Result<()> {
    connection.execute(
        "UPDATE deadlines SET status = 'superseded'
         WHERE opportunity_id = ?1 AND user_id = ?2 AND status <> 'superseded'",
        params![opportunity_id, user_id],
    )?;
    Ok(())
}

fn finish_source_run(
    store: &Store,
    user_id: &str,
    run_id: &str,
    ok: bool,
    items_seen: usize,
    error: Option<&str>,
    not_modified: bool,
) -> Result<()> {
    let connection = store.connection()?;
    connection.execute(
        "UPDATE source_runs
         SET finished_at = ?1, ok = ?2, items_seen = ?3, error = ?4, not_modified = ?5
         WHERE id = ?6 AND user_id = ?7",
        params![
            utc_string(utc_now()),
            ok as i64,
            items_seen as i64,
            error.map(|value| truncate_chars(value, MAX_ERROR_CHARS)),
            not_modified as i64,
            run_id,
            user_id
        ],
    )?;
    Ok(())
}

fn parse_html(body: &str, source: &SourceConfig, max_items: usize) -> Result<Vec<RawItem>> {
    let document = Html::parse_document(body);
    let item_selector = parse_selector(&source.item_selector, "item_selector", source)?;
    let title_selector = parse_selector(&source.title_selector, "title_selector", source)?;
    let date_selector = parse_selector(&source.date_selector, "date_selector", source)?;
    let link_selector = parse_selector(&source.link_selector, "link_selector", source)?;
    let paragraph_selector = Selector::parse("p").ok();

    let mut items = Vec::new();
    for element in document.select(&item_selector).take(max_items) {
        let title = element
            .select(&title_selector)
            .next()
            .map(|element| element_text(&element))
            .unwrap_or_default();
        let link = element
            .select(&link_selector)
            .next()
            .and_then(|element| element.value().attr("href"))
            .or_else(|| element.value().attr("href"))
            .map(str::to_owned);
        let date_text = element.select(&date_selector).next().map(|element| {
            element
                .value()
                .attr("datetime")
                .map(str::to_owned)
                .unwrap_or_else(|| element_text(&element))
        });

        let mut summary = paragraph_selector
            .as_ref()
            .map(|selector| {
                element
                    .select(selector)
                    .map(|element| element_text(&element))
                    .filter(|text| !text.is_empty())
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .unwrap_or_default();
        if summary.is_empty() {
            summary = element_text(&element);
        }
        let title_trimmed = title.trim();
        if !title_trimmed.is_empty()
            && let Some(rest) = summary.strip_prefix(title_trimmed).map(str::to_owned)
        {
            summary = rest.trim().to_owned();
        }

        items.push(RawItem {
            title,
            link,
            date_text: date_text.filter(|text| !text.is_empty()),
            summary,
        });
    }
    Ok(items)
}

fn parse_rss(body: &str, max_items: usize) -> Result<Vec<RawItem>> {
    let channel = rss::Channel::read_from(Cursor::new(body.as_bytes()))
        .map_err(|error| SeraError::External(format!("invalid RSS: {error}")))?;
    let mut items = Vec::new();
    for item in channel.items().iter().take(max_items) {
        let description = item
            .description()
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .or_else(|| {
                item.content()
                    .map(str::trim)
                    .filter(|text| !text.is_empty())
            });
        let date_text = item
            .pub_date()
            .map(str::trim)
            .filter(|date| !date.is_empty())
            .or_else(|| {
                item.dublin_core_ext()
                    .and_then(|dc| dc.dates().first())
                    .map(String::as_str)
                    .map(str::trim)
                    .filter(|date| !date.is_empty())
            })
            .map(str::to_owned);
        items.push(RawItem {
            title: truncate_chars(item.title().unwrap_or_default().trim(), 500),
            link: item
                .link()
                .map(str::trim)
                .filter(|link| !link.is_empty())
                .map(str::to_owned),
            date_text,
            summary: description.map(strip_html).unwrap_or_default(),
        });
    }
    Ok(items)
}

fn parse_selector(value: &str, field: &str, source: &SourceConfig) -> Result<Selector> {
    Selector::parse(value).map_err(|error| {
        SeraError::Config(format!(
            "source {}: invalid {field} {value:?}: {error}",
            source.name
        ))
    })
}

fn element_text(element: &ElementRef<'_>) -> String {
    let mut raw = String::new();
    for node in element.descendants() {
        let scraper::Node::Text(text) = node.value() else {
            continue;
        };
        let hidden_ancestor = node
            .ancestors()
            .take_while(|ancestor| ancestor.id() != element.id())
            .any(|ancestor| {
                matches!(
                    ancestor.value(),
                    scraper::Node::Element(el)
                        if matches!(
                            el.name(),
                            "script" | "style" | "noscript" | "svg" | "template"
                        )
                )
            });
        if !hidden_ancestor {
            raw.push_str(text);
            raw.push(' ');
        }
    }
    truncate_chars(&normalize_ws(&raw), 4000)
}

fn strip_html(value: &str) -> String {
    if !value.contains('<') {
        return truncate_chars(&normalize_ws(value), 4000);
    }
    let fragment = Html::parse_fragment(value);
    element_text(&fragment.root_element())
}

fn resolve_link(base: &Url, href: &str) -> Option<String> {
    let mut joined = base.join(href.trim()).ok()?;
    if !matches!(joined.scheme(), "http" | "https") {
        return None;
    }
    joined.set_fragment(None);
    Some(joined.to_string())
}

fn normalize_ws(value: &str) -> String {
    value.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn normalized_key(value: &str) -> String {
    normalize_ws(value).to_lowercase()
}

/// Conservative withdrawal detection: only the title is inspected so an
/// unrelated phrase in a long summary cannot silently hide an opportunity.
fn looks_withdrawn(title: &str) -> bool {
    const MARKERS: [&str; 15] = [
        "withdrawn",
        "cancelled",
        "canceled",
        "annullato",
        "annullata",
        "ritirato",
        "ritirata",
        "revocato",
        "revocata",
        "annule",
        "annulee",
        "retire",
        "retiree",
        "revoque",
        "revoquee",
    ];
    let folded = fold_accents(&title.to_lowercase());
    folded
        .split(|character: char| !character.is_alphanumeric())
        .any(|word| MARKERS.contains(&word))
}

fn utc_string(value: DateTime<Utc>) -> String {
    value.to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn resolve_local(naive: NaiveDateTime, tz: Tz) -> Option<DateTime<Tz>> {
    match tz.from_local_datetime(&naive) {
        MappedLocalTime::Single(value) => Some(value),
        // Ambiguous local times (fall back) resolve to the earliest instant.
        MappedLocalTime::Ambiguous(earliest, latest) => Some(earliest.min(latest)),
        // Nonexistent local times (spring forward) shift forward by the gap.
        // The gap is one hour in the zones this bot targets; try a few hours
        // to stay safe for unusual transitions.
        MappedLocalTime::None => {
            for hours in 1..=4 {
                let shifted = naive.checked_add_signed(chrono::Duration::hours(hours))?;
                match tz.from_local_datetime(&shifted) {
                    MappedLocalTime::Single(value) => return Some(value),
                    MappedLocalTime::Ambiguous(earliest, latest) => {
                        return Some(earliest.min(latest));
                    }
                    MappedLocalTime::None => {}
                }
            }
            None
        }
    }
}

/// Parse a deadline string without inventing a time of day.
///
/// Supported shapes: RFC 3339, RFC 2822 (RSS `pubDate`), ISO date and
/// date-time, `DD/MM/YYYY`, `DD.MM.YYYY`, `DD-MM-YYYY`, and day + month name +
/// year in English, French or Italian (including `1er` and abbreviations).
/// Date-times with an explicit offset are converted to `tz`.
fn parse_deadline(text: &str, tz: Tz) -> Option<ParsedDeadline> {
    let source_text = normalize_ws(text);
    if source_text.is_empty() || source_text.chars().count() > 200 {
        return None;
    }

    if let Ok(value) = DateTime::parse_from_rfc3339(&source_text) {
        return Some(from_offset(value, tz, &source_text));
    }
    if let Ok(value) = DateTime::parse_from_rfc2822(&source_text) {
        return Some(from_offset(value, tz, &source_text));
    }

    const DATETIME_FORMATS: [&str; 13] = [
        "%Y-%m-%dT%H:%M:%S%.f",
        "%Y-%m-%dT%H:%M",
        "%Y-%m-%d %H:%M:%S",
        "%Y-%m-%d %H:%M",
        "%d/%m/%Y %H:%M:%S",
        "%d/%m/%Y %H:%M",
        "%d.%m.%Y %H:%M:%S",
        "%d.%m.%Y %H:%M",
        "%d-%m-%Y %H:%M:%S",
        "%d-%m-%Y %H:%M",
        "%d %B %Y %H:%M",
        "%d %b %Y %H:%M",
        "%d/%m/%Y %H:%M:%S%.f",
    ];
    for format in DATETIME_FORMATS {
        if let Ok(naive) = NaiveDateTime::parse_from_str(&source_text, format)
            && let Some(local) = resolve_local(naive, tz)
        {
            return Some(from_local(local, &source_text));
        }
    }

    const DATE_FORMATS: [&str; 6] = [
        "%Y-%m-%d", "%d/%m/%Y", "%d.%m.%Y", "%d-%m-%Y", "%d %B %Y", "%d %b %Y",
    ];
    for format in DATE_FORMATS {
        if let Ok(date) = NaiveDate::parse_from_str(&source_text, format) {
            return Some(from_date(date, &source_text));
        }
    }

    if let Some(parsed) = parse_embedded_numeric_date(&source_text, tz) {
        return Some(parsed);
    }

    parse_textual_date(&source_text, tz)
}

fn parse_embedded_numeric_date(text: &str, tz: Tz) -> Option<ParsedDeadline> {
    let tokens: Vec<&str> = text.split_whitespace().collect();
    for (index, raw_token) in tokens.iter().enumerate() {
        let token = raw_token.trim_matches(|character: char| {
            matches!(character, ',' | ';' | ':' | '(' | ')' | '[' | ']')
        });
        let date = ["%Y-%m-%d", "%d/%m/%Y", "%d.%m.%Y", "%d-%m-%Y"]
            .iter()
            .find_map(|format| NaiveDate::parse_from_str(token, format).ok());
        let Some(date) = date else {
            continue;
        };
        let time = tokens
            .iter()
            .skip(index + 1)
            .take(2)
            .find_map(|candidate| parse_hhmm(candidate));
        if let Some(time) = time
            && let Some(local) = resolve_local(date.and_time(time), tz)
        {
            return Some(from_local(local, text));
        }
        return Some(from_date(date, text));
    }
    None
}

fn from_offset(value: DateTime<chrono::FixedOffset>, tz: Tz, source_text: &str) -> ParsedDeadline {
    let local = value.with_timezone(&tz);
    from_local(local, source_text)
}

fn from_local(value: DateTime<Tz>, source_text: &str) -> ParsedDeadline {
    ParsedDeadline {
        due_date: value.format("%Y-%m-%d").to_string(),
        due_time: Some(value.format("%H:%M").to_string()),
        precision: "datetime".to_owned(),
        source_text: source_text.to_owned(),
    }
}

fn from_date(value: NaiveDate, source_text: &str) -> ParsedDeadline {
    ParsedDeadline {
        due_date: value.format("%Y-%m-%d").to_string(),
        due_time: None,
        precision: "date".to_owned(),
        source_text: source_text.to_owned(),
    }
}

fn parse_textual_date(text: &str, tz: Tz) -> Option<ParsedDeadline> {
    let folded = fold_accents(&text.to_lowercase()).replace("1er ", "1 ");
    let tokens: Vec<&str> = folded.split_whitespace().collect();
    for (index, token) in tokens.iter().enumerate() {
        let Some(month) = month_number(token) else {
            continue;
        };
        // Day-Month-Year (`28 October 2026`, `1er fevrier 2027`)
        if let Some(day) = index
            .checked_sub(1)
            .and_then(|prev| leading_u32(tokens[prev]))
            && let Some(year_token) = tokens.get(index + 1)
            && let Some(year) = parse_four_digit_year(year_token)
            && let Some(date) = NaiveDate::from_ymd_opt(year, month, day)
        {
            let time = tokens
                .iter()
                .skip(index + 2)
                .take(3)
                .find_map(|token| parse_hhmm(token));
            if let Some(time) = time
                && let Some(local) = resolve_local(date.and_time(time), tz)
            {
                return Some(from_local(local, text));
            }
            return Some(from_date(date, text));
        }
        // Month-Day-Year (`October 28, 2026`, `Oct 28th 2026`)
        if let Some(day_token) = tokens.get(index + 1)
            && let Some(day) = leading_u32(day_token)
            && let Some(year_token) = tokens.get(index + 2)
            && let Some(year) = parse_four_digit_year(year_token)
            && let Some(date) = NaiveDate::from_ymd_opt(year, month, day)
        {
            let time = tokens
                .iter()
                .skip(index + 3)
                .take(3)
                .find_map(|token| parse_hhmm(token));
            if let Some(time) = time
                && let Some(local) = resolve_local(date.and_time(time), tz)
            {
                return Some(from_local(local, text));
            }
            return Some(from_date(date, text));
        }
    }
    None
}

fn parse_four_digit_year(token: &str) -> Option<i32> {
    let year_text: String = token
        .chars()
        .filter(|character| character.is_ascii_digit())
        .collect();
    if year_text.len() != 4 {
        return None;
    }
    let year: i32 = year_text.parse().ok()?;
    (1900..=2200).contains(&year).then_some(year)
}

fn leading_u32(value: &str) -> Option<u32> {
    let digits: String = value
        .chars()
        .take_while(|character| character.is_ascii_digit())
        .collect();
    if digits.is_empty() {
        None
    } else {
        digits.parse().ok()
    }
}

fn parse_hhmm(value: &str) -> Option<NaiveTime> {
    let trimmed = value.trim_matches(|character: char| {
        matches!(character, ',' | '.' | ';' | ':' | '-' | '(' | ')')
    });
    if trimmed.is_empty() {
        return None;
    }
    let normalized = trimmed.replace(['h', 'H'], ":");
    let normalized = normalized.trim_end_matches(':');
    let parts: Vec<&str> = normalized.split(':').collect();
    if parts.len() != 2 {
        return None;
    }
    let hour: u32 = parts[0].parse().ok()?;
    let minute: u32 = parts[1].parse().ok()?;
    NaiveTime::from_hms_opt(hour, minute, 0)
}

fn fold_accents(value: &str) -> String {
    value
        .nfd()
        .filter(|character| !is_combining_mark(*character))
        .collect()
}

fn month_number(token: &str) -> Option<u32> {
    let token = token.trim_matches(|character: char| !character.is_alphabetic());
    let month = match token {
        "janvier" | "janv" | "gennaio" | "gen" | "january" | "jan" => 1,
        "fevrier" | "fevr" | "febbraio" | "february" | "feb" => 2,
        "mars" | "marzo" | "mar" | "march" => 3,
        "avril" | "avr" | "aprile" | "apr" | "april" => 4,
        "mai" | "maggio" | "mag" | "may" => 5,
        "juin" | "giugno" | "giu" | "june" | "jun" => 6,
        "juillet" | "juil" | "luglio" | "lug" | "july" | "jul" => 7,
        "aout" | "agosto" | "ago" | "august" | "aug" => 8,
        "septembre" | "sept" | "settembre" | "sett" | "set" | "september" | "sep" => 9,
        "octobre" | "oct" | "ottobre" | "ott" | "october" => 10,
        "novembre" | "nov" | "november" => 11,
        "decembre" | "dec" | "dicembre" | "dic" | "december" => 12,
        _ => return None,
    };
    Some(month)
}

#[cfg(test)]
mod tests {
    use super::*;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    const HTML: &str = r#"<!doctype html><html><body>
        <article>
            <h2>Tender A</h2>
            <a href="/tender/a">Details A</a>
            <time datetime="28/10/2026">28 October 2026</time>
            <p>Summary A.</p>
        </article>
        <article>
            <h2>Tender B</h2>
            <a href="https://example.com/b">Details B</a>
            <time>2026-12-01T14:30:00Z</time>
            <p>Summary B.</p>
        </article>
    </body></html>"#;

    const RSS: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
        <rss version="2.0"><channel>
            <title>Feed</title><link>http://localhost/</link>
            <item>
                <title>Grant A</title>
                <link>http://localhost/grant-a</link>
                <pubDate>Wed, 28 Oct 2026 08:00:00 GMT</pubDate>
                <description><![CDATA[<p>Description A</p>]]></description>
            </item>
            <item>
                <title>Grant B</title>
                <link>/grant-b</link>
                <description>Description B</description>
            </item>
        </channel></rss>"#;

    fn store() -> Store {
        Store::open_in_memory(384).unwrap()
    }

    /// The acting user for the watch runs.
    fn admin(store: &Store) -> String {
        store.admin_user_id().unwrap()
    }

    fn fetcher() -> SafeFetcher {
        SafeFetcher::new("SeraBot-test/0.1", 5, 2 * 1024 * 1024)
            .unwrap()
            .allow_insecure_localhost()
    }

    #[tokio::test]
    async fn a_busy_source_is_retried_until_it_answers() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/feed"))
            .respond_with(ResponseTemplate::new(503))
            .up_to_n_times(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/feed"))
            .respond_with(ResponseTemplate::new(200).set_body_string("<rss></rss>"))
            .mount(&server)
            .await;

        let (page, attempts) = fetch_source_page(&fetcher(), &server_url(&server, "/feed"))
            .await
            .unwrap();

        assert_eq!(page.status, 200);
        assert_eq!(attempts, 2);
    }

    #[tokio::test]
    async fn a_source_that_stays_down_stops_at_the_attempt_budget() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/feed"))
            .respond_with(ResponseTemplate::new(503))
            .expect(u64::from(FETCH_ATTEMPTS))
            .mount(&server)
            .await;

        let (page, attempts) = fetch_source_page(&fetcher(), &server_url(&server, "/feed"))
            .await
            .unwrap();

        assert_eq!(page.status, 503);
        assert_eq!(attempts, FETCH_ATTEMPTS);
    }

    #[tokio::test]
    async fn a_missing_source_is_not_retried() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/gone"))
            .respond_with(ResponseTemplate::new(404))
            .expect(1)
            .mount(&server)
            .await;

        let (page, attempts) = fetch_source_page(&fetcher(), &server_url(&server, "/gone"))
            .await
            .unwrap();

        assert_eq!(page.status, 404);
        assert_eq!(attempts, 1);
    }

    fn server_url(server: &MockServer, path: &str) -> String {
        let uri = Url::parse(&server.uri()).unwrap();
        format!("http://localhost:{}{}", uri.port().unwrap(), path)
    }

    fn source(name: &str, url: String, kind: &str) -> SourceConfig {
        SourceConfig {
            name: name.to_owned(),
            url,
            kind: kind.to_owned(),
            enabled: true,
            item_selector: "article".into(),
            title_selector: "h2".into(),
            date_selector: "time".into(),
            link_selector: "a[href]".into(),
        }
    }

    async fn mount_html(server: &MockServer, mock_path: &str, body: &str) {
        Mock::given(method("GET"))
            .and(path(mock_path))
            .respond_with(ResponseTemplate::new(200).set_body_raw(body.to_owned(), "text/html"))
            .mount(server)
            .await;
    }

    #[tokio::test]
    async fn first_run_creates_items_and_date_only_deadlines() {
        let server = MockServer::start().await;
        mount_html(&server, "/tenders", HTML).await;
        let store = store();
        let source = source("portal", server_url(&server, "/tenders"), "html");

        let report = watch_source(
            &store,
            &admin(&store),
            &fetcher(),
            &source,
            "Europe/Rome",
            10,
        )
        .await
        .unwrap();
        assert!(report.ok);
        assert_eq!(report.new, 2);
        assert_eq!(report.changed, 0);
        assert_eq!(report.items_seen, 2);
        assert_eq!(report.failed, 0);

        let connection = store.connection().unwrap();
        let count: i64 = connection
            .query_row("SELECT COUNT(*) FROM opportunities", [], |row| row.get(0))
            .unwrap();
        assert_eq!(count, 2);

        // Date-only: no invented due_time, precision date, original text kept.
        let (due_date, due_time, precision, timezone, source_text): (
            String,
            Option<String>,
            String,
            String,
            String,
        ) = connection
            .query_row(
                "SELECT due_date, due_time, precision, timezone, source_text
                 FROM deadlines ORDER BY due_date ASC LIMIT 1",
                [],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                    ))
                },
            )
            .unwrap();
        assert_eq!(due_date, "2026-10-28");
        assert_eq!(due_time, None);
        assert_eq!(precision, "date");
        assert_eq!(timezone, "Europe/Rome");
        assert_eq!(source_text, "28/10/2026");

        // Explicit UTC datetime is converted to the configured timezone
        // (December is CET, so 14:30 UTC becomes 15:30).
        let (due_date, due_time, precision): (String, Option<String>, String) = connection
            .query_row(
                "SELECT due_date, due_time, precision FROM deadlines
                 WHERE due_date = '2026-12-01'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
        assert_eq!(due_date, "2026-12-01");
        assert_eq!(due_time.as_deref(), Some("15:30"));
        assert_eq!(precision, "datetime");
    }

    #[tokio::test]
    async fn unchanged_items_do_not_increment_revision() {
        let server = MockServer::start().await;
        mount_html(&server, "/tenders", HTML).await;
        let store = store();
        let source = source("portal", server_url(&server, "/tenders"), "html");

        watch_source(
            &store,
            &admin(&store),
            &fetcher(),
            &source,
            "Europe/Rome",
            10,
        )
        .await
        .unwrap();
        let second = watch_source(
            &store,
            &admin(&store),
            &fetcher(),
            &source,
            "Europe/Rome",
            10,
        )
        .await
        .unwrap();

        assert_eq!(second.new, 0);
        assert_eq!(second.changed, 0);
        assert_eq!(second.items_seen, 2);

        let connection = store.connection().unwrap();
        let revisions: Vec<i64> = {
            let mut statement = connection
                .prepare("SELECT revision FROM opportunities ORDER BY title")
                .unwrap();
            let rows = statement.query_map([], |row| row.get(0)).unwrap();
            rows.collect::<std::result::Result<_, _>>().unwrap()
        };
        assert_eq!(revisions, vec![1, 1]);
    }

    #[tokio::test]
    async fn changed_item_increments_revision_and_supersedes_deadline() {
        let server = MockServer::start().await;
        mount_html(
            &server,
            "/v1",
            r#"<article><h2>Tender A</h2><a href="/tender/a">Details</a>
               <time>2026-10-28</time><p>Summary A.</p></article>"#,
        )
        .await;
        mount_html(
            &server,
            "/v2",
            r#"<article><h2>Tender A updated</h2><a href="/tender/a">Details</a>
               <time>2026-11-05</time><p>Summary A changed.</p></article>"#,
        )
        .await;
        let store = store();
        let mut source = source("portal", server_url(&server, "/v1"), "html");
        watch_source(
            &store,
            &admin(&store),
            &fetcher(),
            &source,
            "Europe/Rome",
            10,
        )
        .await
        .unwrap();

        source.url = server_url(&server, "/v2");
        let report = watch_source(
            &store,
            &admin(&store),
            &fetcher(),
            &source,
            "Europe/Rome",
            10,
        )
        .await
        .unwrap();
        assert_eq!(report.new, 0);
        assert_eq!(report.changed, 1);

        let connection = store.connection().unwrap();
        let (title, revision): (String, i64) = connection
            .query_row(
                "SELECT title, revision FROM opportunities WHERE source = 'portal'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(title, "Tender A updated");
        assert_eq!(revision, 2);

        let statuses: Vec<(String, String)> = {
            let mut statement = connection
                .prepare("SELECT due_date, status FROM deadlines ORDER BY due_date")
                .unwrap();
            let rows = statement
                .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
                .unwrap();
            rows.collect::<std::result::Result<_, _>>().unwrap()
        };
        assert_eq!(
            statuses,
            vec![
                ("2026-10-28".to_owned(), "superseded".to_owned()),
                ("2026-11-05".to_owned(), "upcoming".to_owned()),
            ]
        );
    }

    #[tokio::test]
    async fn malformed_date_warns_but_keeps_item() {
        let server = MockServer::start().await;
        mount_html(
            &server,
            "/tenders",
            r#"<article><h2>Tender C</h2><a href="/tender/c">Details</a>
               <time>sometime soon</time><p>Summary C.</p></article>"#,
        )
        .await;
        let store = store();
        let source = source("portal", server_url(&server, "/tenders"), "html");

        let report = watch_source(
            &store,
            &admin(&store),
            &fetcher(),
            &source,
            "Europe/Rome",
            10,
        )
        .await
        .unwrap();
        assert_eq!(report.new, 1);
        assert_eq!(report.failed, 0);
        assert!(
            report
                .warnings
                .iter()
                .any(|warning| warning.contains("could not parse deadline")),
            "{:?}",
            report.warnings
        );

        let connection = store.connection().unwrap();
        let deadlines: i64 = connection
            .query_row("SELECT COUNT(*) FROM deadlines", [], |row| row.get(0))
            .unwrap();
        assert_eq!(deadlines, 0);
    }

    #[tokio::test]
    async fn rss_items_and_rfc2822_dates_are_parsed() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/feed"))
            .respond_with(
                ResponseTemplate::new(200).set_body_raw(RSS.to_owned(), "application/rss+xml"),
            )
            .mount(&server)
            .await;
        let store = store();
        let source = source("feed", server_url(&server, "/feed"), "rss");

        let report = watch_source(
            &store,
            &admin(&store),
            &fetcher(),
            &source,
            "Europe/Rome",
            10,
        )
        .await
        .unwrap();
        assert!(report.ok);
        assert_eq!(report.new, 2);
        assert_eq!(report.failed, 0);

        let connection = store.connection().unwrap();
        let (due_date, due_time, precision): (String, Option<String>, String) = connection
            .query_row(
                "SELECT due_date, due_time, precision FROM deadlines",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
        assert_eq!(due_date, "2026-10-28");
        assert_eq!(due_time.as_deref(), Some("09:00"));
        assert_eq!(precision, "datetime");

        let summary: String = connection
            .query_row(
                "SELECT summary FROM opportunities WHERE title = 'Grant A'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(summary, "Description A");
    }

    #[tokio::test]
    async fn source_failure_is_recorded() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/broken"))
            .respond_with(ResponseTemplate::new(500).set_body_string("boom"))
            .mount(&server)
            .await;
        let store = store();
        let source = source("portal", server_url(&server, "/broken"), "html");

        let report = watch_source(
            &store,
            &admin(&store),
            &fetcher(),
            &source,
            "Europe/Rome",
            10,
        )
        .await
        .unwrap();
        assert!(!report.ok);
        assert_eq!(report.failed, 1);
        assert!(!report.warnings.is_empty());

        let connection = store.connection().unwrap();
        let (ok, error, finished): (i64, Option<String>, Option<String>) = connection
            .query_row(
                "SELECT ok, error, finished_at FROM source_runs WHERE source = 'portal'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
        assert_eq!(ok, 0);
        assert!(error.unwrap_or_default().contains("500"));
        assert!(finished.is_some());
    }

    #[test]
    fn textual_dates_in_french_italian_and_english() {
        let tz: Tz = "Europe/Rome".parse().unwrap();
        let french = parse_deadline("1er février 2027", tz).unwrap();
        assert_eq!(french.due_date, "2027-02-01");
        assert_eq!(french.due_time, None);
        assert_eq!(french.precision, "date");

        let italian = parse_deadline("12 gennaio 2027 14:30", tz).unwrap();
        assert_eq!(italian.due_date, "2027-01-12");
        assert_eq!(italian.due_time.as_deref(), Some("14:30"));
        assert_eq!(italian.precision, "datetime");

        let english = parse_deadline("28 October 2026", tz).unwrap();
        assert_eq!(english.due_date, "2026-10-28");
        assert!(english.due_time.is_none());
    }

    /// Two users watching the same source keep separate opportunity rows:
    /// the second user's run sees the items as new, never as the first
    /// user's changed rows, and neither run touches the other's data.
    #[tokio::test]
    async fn watching_the_same_source_never_crosses_users() {
        let server = MockServer::start().await;
        mount_html(
            &server,
            "/tenders",
            r#"<article><h2>Tender A</h2><a href="/tender/a">Details</a>
               <time>2026-10-28</time><p>Summary A.</p></article>"#,
        )
        .await;
        let store = store();
        let admin = admin(&store);
        let member = store
            .create_user("microsoft:watch-member", "w@example.example", "W")
            .unwrap();
        let source = source("portal", server_url(&server, "/tenders"), "html");

        let first = watch_source(&store, &admin, &fetcher(), &source, "Europe/Rome", 10)
            .await
            .unwrap();
        assert_eq!(first.new, 1);

        let second = watch_source(&store, &member.id, &fetcher(), &source, "Europe/Rome", 10)
            .await
            .unwrap();
        assert_eq!(
            second.new, 1,
            "the member sees the item as their own new row"
        );

        let connection = store.connection().unwrap();
        let owners: Vec<(String, i64)> = {
            let mut statement = connection
                .prepare("SELECT user_id, COUNT(*) FROM opportunities GROUP BY user_id")
                .unwrap();
            let rows = statement
                .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
                .unwrap();
            rows.collect::<std::result::Result<_, _>>().unwrap()
        };
        assert_eq!(owners.len(), 2, "each user owns their own opportunity row");
        assert!(
            owners
                .iter()
                .any(|(user, count)| user == &admin && *count == 1)
        );
        assert!(
            owners
                .iter()
                .any(|(user, count)| user == &member.id && *count == 1)
        );

        // And the source runs are per user.
        let runs: i64 = connection
            .query_row("SELECT COUNT(*) FROM source_runs", [], |row| row.get(0))
            .unwrap();
        assert_eq!(runs, 2);
    }

    #[test]
    fn parses_dates_after_month_word_us_format_and_labelled_iso() {
        let tz: Tz = "Europe/Rome".parse().unwrap();

        let with_may = parse_deadline("Submissions may close 15 June 2026", tz).unwrap();
        assert_eq!(with_may.due_date, "2026-06-15");

        let us_date = parse_deadline("Deadline: October 28, 2026 14:30", tz).unwrap();
        assert_eq!(us_date.due_date, "2026-10-28");
        assert_eq!(us_date.due_time.as_deref(), Some("14:30"));

        let nov_short = parse_deadline("Due: 15 Nov 2026", tz).unwrap();
        assert_eq!(nov_short.due_date, "2026-11-15");

        let labelled_iso = parse_deadline("Deadline: 2026-10-28 17:00", tz).unwrap();
        assert_eq!(labelled_iso.due_date, "2026-10-28");
        assert_eq!(labelled_iso.due_time.as_deref(), Some("17:00"));

        assert!(looks_withdrawn("Appel à projets annulé"));
    }

    #[tokio::test]
    async fn strips_script_style_noise_uses_content_encoded_and_redacts_errors() {
        let server = MockServer::start().await;
        let noisy_html = r#"<!doctype html><html><body>
            <article>
                <h2>Grant D</h2>
                <a href="/grant-d">Read</a>
                <style>.card { color: red; }</style>
                <script>console.log("tracking");</script>
                <p>Clean summary text.</p>
            </article>
        </body></html>"#;
        mount_html(&server, "/noisy", noisy_html).await;

        let rss_content = r#"<?xml version="1.0" encoding="UTF-8"?>
            <rss version="2.0" xmlns:content="http://purl.org/rss/1.0/modules/content/"
                 xmlns:dc="http://purl.org/dc/elements/1.1/">
            <channel><title>Feed</title><link>http://localhost/</link>
                <item>
                    <title>Grant E</title>
                    <link>http://localhost/grant-e</link>
                    <dc:date>2026-11-20</dc:date>
                    <content:encoded><![CDATA[<p>Body from content encoded.</p>]]></content:encoded>
                </item>
            </channel></rss>"#;
        Mock::given(method("GET"))
            .and(path("/rss-content"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_raw(rss_content.to_owned(), "application/rss+xml"),
            )
            .mount(&server)
            .await;

        let store = store();
        let user = admin(&store);
        let html_source = source("html-noisy", server_url(&server, "/noisy"), "html");
        let report = watch_source(&store, &user, &fetcher(), &html_source, "Europe/Rome", 10)
            .await
            .unwrap();
        assert!(report.ok);

        let rss_source = source("rss-content", server_url(&server, "/rss-content"), "rss");
        let report = watch_source(&store, &user, &fetcher(), &rss_source, "Europe/Rome", 10)
            .await
            .unwrap();
        assert!(report.ok);
        assert_eq!(report.new, 1);

        {
            let connection = store.connection().unwrap();
            let html_summary: String = connection
                .query_row(
                    "SELECT summary FROM opportunities WHERE title = 'Grant D'",
                    [],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(html_summary, "Clean summary text.");
            assert!(!html_summary.contains("tracking"));
            assert!(!html_summary.contains("color: red"));

            let rss_summary: String = connection
                .query_row(
                    "SELECT summary FROM opportunities WHERE title = 'Grant E'",
                    [],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(rss_summary, "Body from content encoded.");
        }

        // Failed fetch redacts URL query parameters in source_runs.error.
        let closed_port = {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            listener.local_addr().unwrap().port()
        };
        let bad_source = source(
            "secret-feed",
            format!("http://localhost:{closed_port}/feed?api_key=TOPSECRET"),
            "rss",
        );
        let _ = watch_source(&store, &user, &fetcher(), &bad_source, "Europe/Rome", 10)
            .await
            .unwrap();
        let connection = store.connection().unwrap();
        let stored_err: Option<String> = connection
            .query_row(
                "SELECT error FROM source_runs WHERE source = 'secret-feed'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let err_text = stored_err.expect("failed fetch stores error");
        assert!(
            err_text.contains("fetch failed:"),
            "unexpected error: {err_text}"
        );
        assert!(
            !err_text.contains("TOPSECRET"),
            "error leaked secret: {err_text}"
        );
        assert_eq!(
            redact_url_queries("bad url https://feed.example/rss?api_key=TOPSECRET"),
            "bad url https://feed.example/rss?[redacted]"
        );
    }

    #[tokio::test]
    async fn conditional_cache_short_circuits_304_and_stagger_paces_sources() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/cached.xml"))
            .and(wiremock::matchers::header("if-none-match", "\"etag-1\""))
            .respond_with(ResponseTemplate::new(304).insert_header("etag", "\"etag-1\""))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/cached.xml"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("etag", "\"etag-1\"")
                    .set_body_string(
                        "<rss version=\"2.0\"><channel><item><title>Cached Opportunity</title><link>https://example.org/1</link></item></channel></rss>",
                    ),
            )
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/second.xml"))
            .respond_with(ResponseTemplate::new(200).set_body_string(
                "<rss version=\"2.0\"><channel><item><title>Second Feed</title><link>https://example.org/2</link></item></channel></rss>",
            ))
            .mount(&server)
            .await;

        let store = store();
        let user = admin(&store);
        let src1 = source("cached-feed", server_url(&server, "/cached.xml"), "rss");
        let src2 = source("second-feed", server_url(&server, "/second.xml"), "rss");

        let first = watch_source(&store, &user, &fetcher(), &src1, "Europe/Rome", 10)
            .await
            .unwrap();
        assert!(first.ok);
        assert!(!first.not_modified);
        assert_eq!(first.new, 1);

        let cached = store
            .get_source_http_cache(&user, "cached-feed")
            .unwrap()
            .expect("http cache populated");
        assert_eq!(cached.etag.as_deref(), Some("\"etag-1\""));

        let second = watch_source(&store, &user, &fetcher(), &src1, "Europe/Rome", 10)
            .await
            .unwrap();
        assert!(second.ok);
        assert!(second.not_modified);
        assert_eq!(second.items_seen, 0);

        let statuses = store.list_source_run_status(&user).unwrap();
        let cached_status = statuses.iter().find(|s| s.source == "cached-feed").unwrap();
        assert!(cached_status.ok);
        assert!(cached_status.not_modified);

        // Stagger delay between two enabled sources is honored cleanly.
        let started = std::time::Instant::now();
        let reports = watch_all_with_stagger(
            &store,
            &user,
            &fetcher(),
            &[src1, src2],
            "Europe/Rome",
            Duration::from_millis(60),
        )
        .await
        .unwrap();
        assert_eq!(reports.len(), 2);
        assert!(started.elapsed() >= Duration::from_millis(50));
    }
}
