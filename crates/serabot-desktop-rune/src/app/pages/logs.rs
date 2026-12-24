//! Server logs: level filter, search, and a live tail in a virtualized list.

use std::borrow::Cow;
use std::rc::Rc;
use std::time::{Instant, SystemTime};

use rune::{Cx, El, GrowthSpec, Key, ScrollSpec, TextEdit, Tx, col, el, row, text};
use rune_kit::{
    BadgeVariant, Button, ButtonVariant, IconButton, Kit, SegmentedControl, Skeleton, Switch,
    TextInput,
};
use serabot_desktop::logs::{self, LogEntry};
use serabot_desktop::session::Section;

use crate::app::{App, Scene, icons, shell, theme, widgets};

const LIST_KEY: &str = "logs-list";
/// How long "Copied" stays up.
const COPIED_SECS: f32 = 1.5;
/// How often the live tail asks the server again.
const TAIL_SECS: u64 = 3;

#[derive(Default)]
pub struct State {
    pub search: TextEdit,
    pub wrap: bool,
    pub live: bool,
    /// Which copy button was pressed: a row number, or `usize::MAX` for all.
    copied: Option<(usize, Instant)>,
}

/// Rebuilds the view after `ms`: background data arrives without a redraw of
/// its own.
pub(super) fn wake_in(cx: &Cx<App>, ms: i64) {
    let now = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64);
    cx.wake_at_unix(now + ms);
}

/// An invisible element that runs `run` once every `secs` seconds while it is
/// on screen: its key changes with the clock, so it mounts again.
pub(super) fn every(cx: &Cx<App>, name: &str, secs: u64, run: impl Fn(&mut App) + 'static) -> El {
    let elapsed = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default();
    let bucket = elapsed.as_secs() / secs.max(1);
    let left = (bucket + 1) * secs.max(1) * 1000 - elapsed.as_millis() as u64;
    wake_in(cx, left as i64 + 20);
    el().key(format!("{name}-{bucket}"))
        .on_mount(move |s: &mut App, _: &mut Tx| run(s))
}

pub const SCENES: &[Scene] = &[
    ("logs", |app| {
        seed(app);
        app.session.state.logs = sample();
    }),
    ("logs-empty", |app| {
        seed(app);
    }),
    ("logs-loading", |app| {
        shell::signed_in(app, Section::Logs);
        app.session.state.logs_supported = true;
    }),
    ("logs-failed", |app| {
        seed(app);
        app.session.state.logs_loaded = false;
        app.session.state.logs_error = Some("The server did not answer.".into());
    }),
    ("logs-unsupported", |app| {
        shell::signed_in(app, Section::Logs);
        app.session.state.logs_supported = false;
    }),
    ("logs-filtered", |app| {
        seed(app);
        app.session.state.logs = sample();
        app.ui.logs.search = TextEdit::new("nothing matches this");
    }),
    ("logs-wrapped", |app| {
        seed(app);
        app.session.state.logs = sample();
        app.ui.logs.wrap = true;
    }),
];

fn seed(app: &mut App) {
    shell::signed_in(app, Section::Logs);
    app.session.state.logs_supported = true;
    app.session.state.logs_loaded = true;
}

fn sample() -> Vec<LogEntry> {
    let lines = [
        (
            "info",
            "serabot::runtime",
            "Turn started for the research bot",
        ),
        ("debug", "serabot::gateway", "Tool call allowed: fetch_url"),
        (
            "warn",
            "serabot::route_chain",
            "Model route failed over to the second choice",
        ),
        ("info", "serabot::scheduler", "Routine ran on time"),
        (
            "error",
            "serabot::mail",
            "Could not reach mail.example.invalid on port 993. The next check runs in five minutes and nothing was lost.",
        ),
        ("trace", "serabot::store", "Read 12 rows"),
    ];
    (0..24)
        .map(|i| {
            let (level, target, message) = lines[i % lines.len()];
            LogEntry {
                ts: format!("2026-12-23T09:{:02}:{:02}Z", i / 6, (i * 7) % 60),
                level: level.into(),
                target: target.into(),
                message: message.into(),
            }
        })
        .collect()
}

pub fn view(s: &App, k: &Kit, cx: &mut Cx<App>, _layer: &mut Vec<El>) -> El {
    let state = &s.ui.logs;
    let data = &s.session.state;
    let level = s.session.logs_level.clone();
    let filtered: Vec<LogEntry> =
        logs::filter_entries(&data.logs, level.as_deref(), &state.search.text)
            .into_iter()
            .cloned()
            .collect();
    let total = data.logs.len();
    if !data.logs_loaded && data.logs_supported && data.logs_error.is_none() {
        wake_in(cx, 200);
    } else {
        wake_in(cx, 1000);
    }

    let mut head = row().w_full().items_center().gap(12.0).child(
        col()
            .grow(1.0)
            .min_w(0.0)
            .gap(4.0)
            .child(
                text("Logs")
                    .font(theme::PAGE_TITLE)
                    .color(k.c.text_base)
                    .role("heading"),
            )
            .child(widgets::muted(
                k,
                "The server's recent log lines. Secrets are redacted by the server.",
            )),
    );
    if data.logs_loaded && total > 0 {
        head = head.child(
            text(format!("{} of {total}", filtered.len()))
                .font(k.ty.small)
                .color(k.c.text_muted),
        );
    }
    head = head
        .child(
            Switch::new(state.live)
                .label("Live tail")
                .on_toggle(|s: &mut App| s.ui.logs.live = !s.ui.logs.live)
                .build(k),
        )
        .child(
            Button::new("Refresh")
                .icon(&icons::REFRESH)
                .variant(ButtonVariant::Neutral)
                .disabled(!data.logs_loaded && !data.logs_supported)
                .on_press(|s: &mut App| s.session.refresh_logs())
                .build(k),
        );

    let mut page = col()
        .key("logs-page")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .padding(24.0)
        .gap(12.0)
        .on_mount(|s: &mut App, _: &mut Tx| {
            s.ui.logs.search = TextEdit::new(if s.ui.logs.search.text.is_empty() {
                s.session.logs_query.clone()
            } else {
                s.ui.logs.search.text.clone()
            });
        })
        .child(head)
        .child(toolbar(s, k, &filtered));
    if state.live && data.logs_supported {
        page = page.child(every(cx, "logs-tail", TAIL_SECS, |s: &mut App| {
            if s.session.ready() {
                s.session.refresh_logs();
            }
        }));
    }
    page.child(body(s, k, cx, filtered))
}

fn fetch(s: &mut App) {
    let level = s.session.logs_level.clone();
    let query = s.ui.logs.search.text.clone();
    s.session.set_logs_filter(level, query);
}

fn clear(s: &mut App) {
    s.ui.logs.search = TextEdit::default();
    s.session.set_logs_filter(None, String::new());
}

fn toolbar(s: &App, k: &Kit, filtered: &[LogEntry]) -> El {
    let state = &s.ui.logs;
    let level = s.session.logs_level.as_deref();
    let mut labels = vec!["All"];
    labels.extend(logs::LEVELS);
    let selected = match level {
        None => 0,
        Some(value) => logs::LEVELS
            .iter()
            .position(|l| *l == value)
            .map_or(0, |i| i + 1),
    };
    let levels = SegmentedControl::new(&labels, Some(selected))
        .key("logs-level")
        .label("Lowest level to show")
        .fit()
        .on_pick(|s: &mut App, i, _| {
            let level = i
                .checked_sub(1)
                .and_then(|i| logs::LEVELS.get(i))
                .map(|l| (*l).to_owned());
            let query = s.ui.logs.search.text.clone();
            s.session.set_logs_filter(level, query);
        })
        .build(k);

    let search = TextInput::new(&state.search)
        .placeholder("Filter message or source. Enter asks the server")
        .label("Search logs")
        .on_edit(|s: &mut App| &mut s.ui.logs.search)
        .on_submit(|s: &mut App, _| fetch(s))
        .on_key(|s: &mut App, event, _| {
            if event.key == Key::Escape && !s.ui.logs.search.text.is_empty() {
                s.ui.logs.search = TextEdit::default();
                fetch(s);
                return true;
            }
            false
        })
        .build(k)
        .grow(1.0)
        .min_w(200.0);

    let has_filters = level.is_some() || !state.search.text.trim().is_empty();
    let mut actions = row().w_full().items_center().gap(8.0).child(search).child(
        Button::new("Fetch")
            .variant(ButtonVariant::Submit)
            .on_press(fetch)
            .build(k),
    );
    if has_filters {
        actions = actions.child(
            Button::new("Clear")
                .variant(ButtonVariant::Ghost)
                .on_press(clear)
                .build(k),
        );
    }

    let mut second = row()
        .w_full()
        .items_center()
        .gap(12.0)
        .child(levels)
        .child(el().grow(1.0))
        .child(
            Switch::new(state.wrap)
                .label("Wrap lines")
                .on_toggle(|s: &mut App| s.ui.logs.wrap = !s.ui.logs.wrap)
                .build(k),
        );
    if !filtered.is_empty() {
        let all = logs::format_plain_lines(&filtered.iter().collect::<Vec<_>>());
        let done = copied(s, usize::MAX);
        second = second
            .child(
                Button::new(if done { "Copied" } else { "Copy" })
                    .icon(if done { &icons::CHECK } else { &icons::COPY })
                    .variant(ButtonVariant::Ghost)
                    .on_press(move |s: &mut App, tx: &mut Tx| {
                        tx.copy(all.clone());
                        s.ui.logs.copied = Some((usize::MAX, Instant::now()));
                    })
                    .build(k),
            )
            .child(
                Button::new("Latest")
                    .icon(&icons::ARROW_DOWN)
                    .variant(ButtonVariant::Ghost)
                    .on_press(|_: &mut App, tx: &mut Tx| tx.scroll_to_bottom(LIST_KEY))
                    .build(k),
            );
    }
    col().w_full().gap(8.0).child(actions).child(second)
}

fn copied(s: &App, which: usize) -> bool {
    s.ui.logs
        .copied
        .is_some_and(|(row, at)| row == which && at.elapsed().as_secs_f32() < COPIED_SECS)
}

fn body(s: &App, k: &Kit, cx: &mut Cx<App>, filtered: Vec<LogEntry>) -> El {
    let data = &s.session.state;
    let failed = |message: &str| {
        widgets::failed(k, &format!("Could not load logs. {message}"), |s| {
            s.session.retry_section_load()
        })
    };
    if !data.logs_supported {
        return widgets::empty(
            k,
            &icons::ALERT,
            "Logs are not available",
            "This server does not provide logs yet. Update SeraBot on the server to see them.",
            None,
        );
    }
    if !data.logs_loaded {
        if let Some(error) = s
            .session
            .section_load_error
            .as_deref()
            .or(data.logs_error.as_deref())
        {
            return failed(error);
        }
        return col()
            .w_full()
            .gap(8.0)
            .label("Loading logs")
            .children((0..8).map(|i| {
                Skeleton::new()
                    .build(k)
                    .key(format!("logs-skeleton-{i}"))
                    .h(20.0)
                    .w_full()
            }));
    }
    if data.logs.is_empty() {
        if let Some(error) = data.logs_error.as_deref() {
            return failed(error);
        }
        return widgets::empty(
            k,
            &icons::LOGS,
            "No log entries yet",
            "Lines appear once the server starts a task, a routine or a sign-in.",
            None,
        );
    }
    let mut body = col().w_full().grow(1.0).min_h(0.0).gap(8.0);
    if let Some(error) = data.logs_error.as_deref() {
        body = body.child(failed(error));
    }
    if filtered.is_empty() {
        return body.child(widgets::empty(
            k,
            &icons::SEARCH,
            "No lines match these filters",
            "Clear the level or search to see every line.",
            Some(
                Button::new("Clear filters")
                    .variant(ButtonVariant::Neutral)
                    .on_press(clear)
                    .build(k),
            ),
        ));
    }
    if s.ui.logs.copied.is_some() {
        wake_in(cx, (COPIED_SECS * 1000.0) as i64);
    }
    let wrap = s.ui.logs.wrap;
    let done = (0..filtered.len()).find(|&i| copied(s, i));
    let rows = Rc::new(filtered);
    let count = rows.len();
    let kit = k.clone();
    body.child(
        col()
            .key(LIST_KEY)
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .radius(k.radius.lg)
            .border(1.0, k.c.border_weak)
            .role("log")
            .label("Server logs")
            .growth(GrowthSpec::default())
            .scroll(ScrollSpec::stick_bottom())
            .virtual_rows(
                count,
                32.0,
                |_: &App, i| Cow::Owned(format!("log-row-{i}")),
                move |_: &App, i| line(&kit, i, &rows[i], wrap, done == Some(i)),
            ),
    )
}

fn line(k: &Kit, i: usize, entry: &LogEntry, wrap: bool, done: bool) -> El {
    let tone = match entry.level.as_str() {
        "error" => Some(BadgeVariant::Danger),
        "warn" => Some(BadgeVariant::Warning),
        _ => None,
    };
    let color = match tone {
        Some(BadgeVariant::Danger) => k.c.danger.fg,
        Some(_) => k.c.warning.fg,
        None => k.c.text_muted,
    };
    let message = text(entry.message.clone())
        .font(k.ty.ui)
        .color(k.c.text_base)
        .selectable(true)
        .grow(1.0)
        .min_w(0.0);
    let message = if wrap {
        message.wrap()
    } else {
        message.truncate()
    };
    let plain = logs::format_line(entry);
    row()
        .w_full()
        .items_center()
        .gap(8.0)
        .px(12.0)
        .min_h(32.0)
        .child(
            text(logs::time_of(&entry.ts).to_owned())
                .font(k.ty.small)
                .color(k.c.text_muted)
                .w(64.0),
        )
        .child(
            text(entry.level.clone())
                .font(k.ty.small_medium)
                .color(color)
                .w(40.0),
        )
        .child(
            text(entry.target.clone())
                .font(k.ty.small)
                .color(k.c.text_muted)
                .truncate()
                .w(140.0),
        )
        .child(message)
        .child(
            IconButton::new(if done { &icons::CHECK } else { &icons::COPY })
                .label(if done {
                    "Copied log line"
                } else {
                    "Copy log line"
                })
                .on_press(move |s: &mut App, tx: &mut Tx| {
                    tx.copy(plain.clone());
                    s.ui.logs.copied = Some((i, Instant::now()));
                })
                .build(k),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::shell::test_support::{press, renders, runtime, shows};
    use serabot_desktop::session::Theme;

    #[test]
    fn scenes_draw() {
        renders(SCENES);
    }

    #[test]
    fn filters_and_switches_change_state() {
        let mut rt = runtime(SCENES[0].1, (1280.0, 820.0), Theme::Dark);
        assert!(shows(&rt, "24 of 24"));
        press(&mut rt, "error");
        assert_eq!(rt.state.session.logs_level.as_deref(), Some("error"));
        assert!(shows(&rt, "4 of 24"));
        press(&mut rt, "Clear");
        assert_eq!(rt.state.session.logs_level, None);
        press(&mut rt, "Wrap lines");
        assert!(rt.state.ui.logs.wrap);
        press(&mut rt, "Live tail");
        assert!(rt.state.ui.logs.live);
        press(&mut rt, "Copy");
        assert!(shows(&rt, "Copied"));
    }

    #[test]
    fn the_empty_filter_result_offers_a_way_back() {
        let mut rt = runtime(SCENES[5].1, (920.0, 620.0), Theme::Light);
        assert!(shows(&rt, "No lines match these filters"));
        press(&mut rt, "Clear filters");
        assert!(rt.state.ui.logs.search.text.is_empty());
        assert!(shows(&rt, "24 of 24"));
    }
}
