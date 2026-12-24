//! The Problems panel: counts, the check command and each diagnostic.

use rune::{El, Tx, col, row, text};
use rune_kit::{Button, ButtonVariant, Kit, TextInput};
use serabot_desktop::projects::{
    CheckStatus, DiagRow, DiagSummary, is_editable_name, summarize_diagnostics,
};

use super::{Next, State, load};
use crate::app::{App, icons, widgets};

/// Problems drawn at once; the rest are counted.
const MAX_ROWS: usize = 100;

/// The check's state in words, coloured to match.
pub fn status_word(k: &Kit, status: CheckStatus) -> El {
    let colour = match status {
        CheckStatus::Passing => k.c.success.fg,
        CheckStatus::Warnings => k.c.warning.fg,
        CheckStatus::Failing | CheckStatus::Errored => k.c.danger.fg,
        CheckStatus::Running => k.c.text_accent,
        CheckStatus::Unchecked => k.c.text_muted,
    };
    text(status.label()).font(k.ty.small_medium).color(colour)
}

/// Server diagnostics plus the live ones from rust-analyzer.
pub fn all_rows(s: &App) -> Vec<DiagRow> {
    let state = &s.ui.projects;
    let mut rows = state.diag_rows.clone();
    if s.session.prefs.lsp_enabled {
        rows.extend(state.lsp.live_diags().iter().cloned());
    }
    rows
}

pub fn summary(state: &State, lsp_enabled: bool) -> DiagSummary {
    let live = if lsp_enabled {
        state.lsp.live_diags()
    } else {
        &[]
    };
    let mut all = state.diag_rows.clone();
    all.extend(live.iter().cloned());
    let checking = state.check_busy;
    let mut summary = summarize_diagnostics(state.diag_run.as_ref(), &all, checking);
    if live.is_empty() || checking {
        return summary;
    }
    let count = |want: &str| live.iter().filter(|d| d.severity == want).count() as u64;
    let errors = count("error");
    let warnings = count("warning");
    let notes = live.len() as u64 - errors - warnings;
    if state.diag_run.is_none() {
        summary.errors = errors;
        summary.warnings = warnings;
        summary.notes = notes;
        summary.status = if errors > 0 {
            CheckStatus::Failing
        } else if warnings > 0 {
            CheckStatus::Warnings
        } else {
            CheckStatus::Passing
        };
    } else {
        summary.errors += errors;
        summary.warnings += warnings;
        summary.notes += notes;
        if summary.errors > 0 {
            summary.status = CheckStatus::Failing;
        } else if summary.warnings > 0
            && summary.status != CheckStatus::Failing
            && summary.status != CheckStatus::Errored
        {
            summary.status = CheckStatus::Warnings;
        }
    }
    summary
}

fn location(row: &DiagRow) -> String {
    let mut out = row.file.clone();
    if let Some(line) = row.line {
        out.push_str(&format!(":{line}"));
        if let Some(column) = row.column {
            out.push_str(&format!(":{column}"));
        }
    }
    out
}

fn entry(k: &Kit, state: &State, i: usize, diag: &DiagRow) -> El {
    let colour = match diag.severity.as_str() {
        "error" => k.c.danger.fg,
        "warning" => k.c.warning.fg,
        _ => k.c.text_muted,
    };
    let target = state
        .files
        .iter()
        .find(|f| f.path == diag.file)
        .filter(|f| is_editable_name(&f.name))
        .map(|f| (f.path.clone(), diag.line));
    let mut head = format!("{} {}", diag.severity, location(diag));
    if let Some(code) = &diag.code {
        head.push_str(&format!(" [{code}]"));
    }
    let mut body = col()
        .key(format!("problem-{i}"))
        .w_full()
        .gap(2.0)
        .padding(8.0)
        .radius(k.radius.md)
        .child(
            text(head.clone())
                .font(k.ty.small_medium)
                .color(colour)
                .wrap(),
        )
        .child(
            text(diag.message.clone())
                .font(k.ty.small)
                .color(k.c.text_base)
                .wrap(),
        );
    if let Some((path, line)) = target {
        body = body
            .role("button")
            .label(format!("{head}: {}", diag.message))
            .focusable(true)
            .hover_fill(k.c.hover)
            .on_press(move |s: &mut App, tx: &mut Tx| {
                load::go(s, tx, Next::File(path.clone(), line));
            });
    }
    body
}

pub fn panel(s: &App, k: &Kit) -> El {
    let state = &s.ui.projects;
    let summary = summary(state, s.session.prefs.lsp_enabled);
    let rows = all_rows(s);
    let count = |n: u64, word: &str, colour| {
        text(format!("{n} {word}{}", if n == 1 { "" } else { "s" }))
            .font(k.ty.small_medium)
            .color(colour)
    };
    let head = row()
        .w_full()
        .items_center()
        .gap(8.0)
        .child(widgets::section_title(k, "Problems"))
        .child(col().grow(1.0).min_w(0.0))
        .child(
            Button::new(if state.check_busy {
                "Checking"
            } else {
                "Run checks"
            })
            .variant(ButtonVariant::Neutral)
            .leading(rune::icon(&icons::BOLT, 16.0))
            .disabled(state.check_busy || state.selected.is_none())
            .on_press(|s: &mut App, tx: &mut Tx| load::run_check(s, tx))
            .build(k)
            .key("check-run"),
        );
    let counts = row()
        .w_full()
        .flex_wrap()
        .items_center()
        .gap(12.0)
        .child(count(summary.errors, "error", k.c.danger.fg))
        .child(count(summary.warnings, "warning", k.c.warning.fg))
        .child(count(summary.notes, "note", k.c.text_muted))
        .child(status_word(k, summary.status));
    let command = row()
        .w_full()
        .items_center()
        .gap(8.0)
        .child(
            col().grow(1.0).min_w(0.0).child(
                TextInput::new(&state.check_cmd)
                    .placeholder(r#"["cargo","check","--message-format=json"]"#)
                    .label("Check command (JSON list or words)")
                    .width(None)
                    .on_edit(|s: &mut App| &mut s.ui.projects.check_cmd)
                    .on_submit(|s: &mut App, tx| load::save_check(s, tx))
                    .build(k)
                    .key("check-command"),
            ),
        )
        .child(
            Button::new("Save command")
                .variant(ButtonVariant::Ghost)
                .disabled(state.check_busy)
                .on_press(|s: &mut App, tx: &mut Tx| load::save_check(s, tx))
                .build(k)
                .key("check-save"),
        );
    let mut panel = col()
        .w_full()
        .gap(8.0)
        .child(head)
        .child(counts)
        .child(widgets::muted(k, "Check command"))
        .child(command);
    if let Some(error) = &summary.error_message {
        panel = panel.child(
            text(error.clone())
                .font(k.ty.ui)
                .color(k.c.danger.fg)
                .wrap(),
        );
    }
    if state.check_busy {
        return panel.child(widgets::muted(k, "Running project check"));
    }
    if rows.is_empty() {
        let note = if summary.status == CheckStatus::Unchecked {
            "Not checked yet. Save a command and run the checks."
        } else {
            "No problems found."
        };
        return panel.child(widgets::muted(k, note));
    }
    for (i, diag) in rows.iter().take(MAX_ROWS).enumerate() {
        panel = panel.child(entry(k, state, i, diag));
    }
    if rows.len() > MAX_ROWS {
        panel = panel.child(widgets::muted(
            k,
            &format!("{} more problems are not shown.", rows.len() - MAX_ROWS),
        ));
    }
    panel
}
