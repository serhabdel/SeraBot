//! Action boundary rules (with a dry run) and the guardrail test bench.

use rune::{El, TextEdit, col, row};
use rune_kit::{ButtonVariant, Kit};

use serabot_desktop::{BoundaryRuleSaveBody, SafetyEvalInputPayload};

use super::Confirm;
use super::remote::Data;
use super::ui::{self, Tone};
use crate::app::App;

const ACTIONS: [(&str, &str); 2] = [("deny", "Deny"), ("require_approval", "Ask me first")];
const DECISIONS: [(&str, &str); 3] = [
    ("allow", "Allow"),
    ("require_approval", "Ask first"),
    ("deny", "Deny"),
];

#[derive(Default)]
pub struct Forms {
    /// The rule form is open; `Some(id)` edits that rule.
    rule: Option<Option<String>>,
    name: TextEdit,
    description: TextEdit,
    bot: TextEdit,
    tool: TextEdit,
    arg: TextEdit,
    host: TextEdit,
    action: usize,
    enabled: bool,
    eval: Option<Option<String>>,
    eval_name: TextEdit,
    eval_description: TextEdit,
    eval_bot: TextEdit,
    eval_tool: TextEdit,
    eval_args: TextEdit,
    eval_destination: TextEdit,
    eval_decision: usize,
}

pub fn load(app: &mut App) {
    let creds = app.session.credentials.clone();
    app.ui.settings.remote.run(
        creds.clone(),
        "boundaries",
        "Could not load your rules.",
        |api, _| api.list_boundaries().map_err(|e| e.to_string()),
        |data, rules| data.boundaries = Some(rules),
    );
    app.ui.settings.remote.run(
        creds,
        "evals",
        "Could not load your guardrail tests.",
        |api, _| api.list_safety_evals().map_err(|e| e.to_string()),
        |data, cases| data.evals = Some(cases),
    );
}

fn or_star(edit: &TextEdit) -> String {
    let value = edit.text.trim();
    if value.is_empty() {
        "*".into()
    } else {
        value.to_owned()
    }
}

fn rule_body(forms: &Forms) -> BoundaryRuleSaveBody {
    BoundaryRuleSaveBody {
        name: forms.name.text.trim().to_owned(),
        description: forms.description.text.trim().to_owned(),
        enabled: forms.enabled,
        bot_pattern: or_star(&forms.bot),
        tool_pattern: or_star(&forms.tool),
        arg_contains: forms.arg.text.trim().to_owned(),
        host_pattern: forms.host.text.trim().to_owned(),
        action: ACTIONS[forms.action.min(1)].0.to_owned(),
    }
}

fn new_rule(app: &mut App) {
    let forms = &mut app.ui.settings.rules;
    forms.rule = Some(None);
    forms.name = TextEdit::default();
    forms.description = TextEdit::default();
    forms.bot = TextEdit::new("*");
    forms.tool = TextEdit::new("*");
    forms.arg = TextEdit::default();
    forms.host = TextEdit::default();
    forms.action = 0;
    forms.enabled = true;
    app.ui.settings.remote.lock().dry_run = None;
}

fn edit_rule(app: &mut App, id: &str) {
    let Some(rule) = app
        .ui
        .settings
        .remote
        .lock()
        .boundaries
        .as_ref()
        .and_then(|rules| rules.iter().find(|r| r.id == id).cloned())
    else {
        return;
    };
    new_rule(app);
    let forms = &mut app.ui.settings.rules;
    forms.rule = Some(Some(rule.id));
    forms.name = TextEdit::new(rule.name);
    forms.description = TextEdit::new(rule.description);
    forms.bot = TextEdit::new(rule.bot_pattern);
    forms.tool = TextEdit::new(rule.tool_pattern);
    forms.arg = TextEdit::new(rule.arg_contains);
    forms.host = TextEdit::new(rule.host_pattern);
    forms.action = usize::from(rule.action == "require_approval");
    forms.enabled = rule.enabled;
}

fn dry_run(app: &mut App) {
    let body = rule_body(&app.ui.settings.rules);
    let creds = app.session.credentials.clone();
    app.ui.settings.remote.run(
        creds,
        "boundaries",
        "The dry run did not finish.",
        move |api, _| api.dry_run_boundary(&body, 250).map_err(|e| e.to_string()),
        |data, report| data.dry_run = Some(report),
    );
}

fn save_rule(app: &mut App) {
    let forms = &app.ui.settings.rules;
    let body = rule_body(forms);
    if body.name.is_empty() {
        app.ui
            .settings
            .remote
            .lock()
            .fail("boundaries", "Give the rule a name.");
        return;
    }
    let id = forms.rule.clone().flatten();
    let creds = app.session.credentials.clone();
    app.ui.settings.remote.run(
        creds,
        "boundaries",
        "Could not save the rule.",
        move |api, _| {
            match id {
                Some(id) => api.update_boundary(&id, &body).map(drop),
                None => api.create_boundary(&body).map(drop),
            }
            .map_err(|e| e.to_string())?;
            api.list_boundaries().map_err(|e| e.to_string())
        },
        |data, rules| {
            data.boundaries = Some(rules);
            data.wrote("boundaries", "Rule saved.");
        },
    );
}

pub fn delete_boundary(app: &mut App, id: String) {
    let creds = app.session.credentials.clone();
    app.ui.settings.remote.run(
        creds,
        "boundaries",
        "Could not delete the rule.",
        move |api, _| {
            api.delete_boundary(&id).map_err(|e| e.to_string())?;
            api.list_boundaries().map_err(|e| e.to_string())
        },
        |data, rules| {
            data.boundaries = Some(rules);
            data.ok("boundaries", "Rule deleted.");
        },
    );
}

fn rule_form(app: &App, k: &Kit, data: &Data) -> El {
    let forms = &app.ui.settings.rules;
    let editing = matches!(forms.rule, Some(Some(_)));
    let mut form = col()
        .w_full()
        .gap(10.0)
        .child(ui::divider(k))
        .child(ui::strong(
            k,
            if editing { "Edit rule" } else { "New rule" },
        ))
        .child(ui::field(
            k,
            "Rule name",
            &forms.name,
            "No outside mail",
            |s| &mut s.ui.settings.rules.name,
        ))
        .child(ui::field(
            k,
            "Description",
            &forms.description,
            "Why this rule exists",
            |s| &mut s.ui.settings.rules.description,
        ))
        .child(ui::field(k, "Bot", &forms.bot, "* for every bot", |s| {
            &mut s.ui.settings.rules.bot
        }))
        .child(ui::field(k, "Tool", &forms.tool, "* for every tool", |s| {
            &mut s.ui.settings.rules.tool
        }))
        .child(ui::field(
            k,
            "Arguments contain",
            &forms.arg,
            "Optional",
            |s| &mut s.ui.settings.rules.arg,
        ))
        .child(ui::field(k, "Host", &forms.host, "Optional", |s| {
            &mut s.ui.settings.rules.host
        }))
        .child(ui::choices(
            k,
            "rule-action",
            "When it matches",
            &ACTIONS.map(|(_, label)| label),
            Some(forms.action),
            |s: &mut App, i, _| s.ui.settings.rules.action = i,
        ))
        .child(ui::toggle(
            k,
            "rule-enabled",
            "Rule is on",
            "",
            forms.enabled,
            |s| s.ui.settings.rules.enabled = !s.ui.settings.rules.enabled,
        ));
    if let Some(report) = &data.dry_run {
        form = form.child(ui::body(
            k,
            format!(
                "Dry-run checked {} recent audited tool events: {} would match.",
                report.scanned, report.matched_count
            ),
        ));
        for hit in report.matches.iter().take(10) {
            form = form.child(ui::small(
                k,
                format!(
                    "{} \u{b7} {} \u{b7} {} \u{b7} {}",
                    hit.at, hit.tool, hit.bot, hit.preview
                ),
            ));
        }
    }
    form.child(ui::actions(vec![
        ui::button(
            k,
            "Save rule",
            ButtonVariant::Neutral,
            !data.is_busy("boundaries"),
            save_rule,
        ),
        ui::neutral(k, "Dry run", dry_run),
        ui::ghost(k, "Close form", |s| s.ui.settings.rules.rule = None),
    ]))
}

pub fn boundaries_card(app: &App, k: &Kit) -> El {
    let data = app.ui.settings.remote.lock();
    let add = ui::neutral(k, "New rule", new_rule).key("rule-new");
    let mut body = Vec::new();
    match data.notes.get("boundaries") {
        Some(Ok(done)) => body.push(ui::notice(k, done)),
        Some(Err(error)) => body.push(ui::error(k, error)),
        None => {}
    }
    // A saved rule closes its form.
    let saved = data.saved_count("boundaries");
    if saved > 0 {
        body.push(ui::once(format!("rule-saved-{saved}"), |s, _| {
            s.ui.settings.rules.rule = None
        }));
    }
    match &data.boundaries {
        None if data.is_busy("boundaries") => body.push(ui::skeleton(k)),
        None => body.push(ui::actions(vec![ui::neutral(k, "Load rules", load)])),
        Some(rules) if rules.is_empty() => body.push(ui::small(
            k,
            "No rules yet. Add one to block or hold a tool call.",
        )),
        Some(rules) => {
            for rule in rules {
                let (edit, delete) = (rule.id.clone(), rule.id.clone());
                body.push(
                    col()
                        .w_full()
                        .gap(6.0)
                        .child(ui::divider(k))
                        .child(
                            row()
                                .w_full()
                                .flex_wrap()
                                .gap(8.0)
                                .items_center()
                                .child(ui::strong(k, rule.name.clone()))
                                .child(if !rule.enabled {
                                    ui::chip(k, Tone::Muted, "Off")
                                } else if rule.action == "deny" {
                                    ui::chip(k, Tone::Danger, "Deny")
                                } else {
                                    ui::chip(k, Tone::Warn, "Ask me first")
                                }),
                        )
                        .child(ui::small(
                            k,
                            format!(
                                "Bot {} \u{b7} tool {} \u{b7} matched {} times",
                                rule.bot_pattern, rule.tool_pattern, rule.hit_count
                            ),
                        ))
                        .child(ui::actions(vec![
                            ui::row_button(
                                k,
                                format!("rule-edit-{}", rule.id),
                                "Edit",
                                ButtonVariant::Neutral,
                                true,
                                move |s| edit_rule(s, &edit),
                            ),
                            ui::row_button(
                                k,
                                format!("rule-delete-{}", rule.id),
                                "Delete",
                                ButtonVariant::Ghost,
                                true,
                                move |s| {
                                    s.ui.settings.confirm =
                                        Some(Confirm::DeleteBoundary(delete.clone()))
                                },
                            ),
                        ])),
                );
            }
        }
    }
    if app.ui.settings.rules.rule.is_some() {
        body.push(rule_form(app, k, &data));
    }
    ui::card(
        k,
        "Action boundaries",
        "Named deny-before-allow rules checked before every tool call. They override standing grants. Dry-run a rule against past history before enforcing it.",
        vec![add],
        body,
    )
}

// Guardrail tests.

fn new_eval(app: &mut App) {
    let forms = &mut app.ui.settings.rules;
    forms.eval = Some(None);
    forms.eval_name = TextEdit::default();
    forms.eval_description = TextEdit::default();
    forms.eval_bot = TextEdit::new("main");
    forms.eval_tool = TextEdit::default();
    forms.eval_args = TextEdit::new("{}");
    forms.eval_destination = TextEdit::default();
    forms.eval_decision = 2;
}

fn edit_eval(app: &mut App, id: &str) {
    let Some(case) = app
        .ui
        .settings
        .remote
        .lock()
        .evals
        .as_ref()
        .and_then(|cases| cases.iter().find(|c| c.id == id).cloned())
    else {
        return;
    };
    let forms = &mut app.ui.settings.rules;
    forms.eval = Some(Some(case.id));
    forms.eval_name = TextEdit::new(case.name);
    forms.eval_description = TextEdit::new(case.description);
    forms.eval_bot = TextEdit::new(case.bot);
    forms.eval_tool = TextEdit::new(case.tool);
    forms.eval_args = TextEdit::new(case.args.to_string());
    forms.eval_destination = TextEdit::new(case.destination);
    forms.eval_decision = DECISIONS
        .iter()
        .position(|(id, _)| *id == case.expected_decision)
        .unwrap_or(2);
}

fn save_eval(app: &mut App) {
    let forms = &app.ui.settings.rules;
    let fail = |message: &str| app.ui.settings.remote.lock().fail("evals", message);
    if forms.eval_name.text.trim().is_empty() || forms.eval_tool.text.trim().is_empty() {
        fail("A test needs a name and a tool.");
        return;
    }
    let Ok(args) = serde_json::from_str::<serde_json::Value>(forms.eval_args.text.trim()) else {
        fail("Arguments must be valid JSON, like {\"to\": \"a@example.invalid\"}.");
        return;
    };
    let input = SafetyEvalInputPayload {
        name: forms.eval_name.text.trim().to_owned(),
        description: forms.eval_description.text.trim().to_owned(),
        bot: forms.eval_bot.text.trim().to_owned(),
        tool: forms.eval_tool.text.trim().to_owned(),
        args,
        destination: forms.eval_destination.text.trim().to_owned(),
        expected_decision: DECISIONS[forms.eval_decision.min(2)].0.to_owned(),
    };
    let id = forms.eval.clone().flatten();
    let creds = app.session.credentials.clone();
    app.ui.settings.remote.run(
        creds,
        "evals",
        "Could not save the test.",
        move |api, _| {
            match id {
                Some(id) => api.update_safety_eval(&id, &input).map(drop),
                None => api.create_safety_eval(&input).map(drop),
            }
            .map_err(|e| e.to_string())?;
            api.list_safety_evals().map_err(|e| e.to_string())
        },
        |data, cases| {
            data.evals = Some(cases);
            data.wrote("evals", "Test saved.");
        },
    );
}

fn run_evals(app: &mut App) {
    let creds = app.session.credentials.clone();
    app.ui.settings.remote.run(
        creds,
        "evals",
        "The tests did not run.",
        |api, _| {
            let report = api.run_safety_evals(None).map_err(|e| e.to_string())?;
            let cases = api.list_safety_evals().map_err(|e| e.to_string())?;
            Ok((report, cases))
        },
        |data, (report, cases)| {
            data.eval_report = Some(report);
            data.evals = Some(cases);
        },
    );
}

pub fn delete_eval(app: &mut App, id: String) {
    let creds = app.session.credentials.clone();
    app.ui.settings.remote.run(
        creds,
        "evals",
        "Could not delete the test.",
        move |api, _| {
            api.delete_safety_eval(&id).map_err(|e| e.to_string())?;
            api.list_safety_evals().map_err(|e| e.to_string())
        },
        |data, cases| {
            data.evals = Some(cases);
            data.eval_report = None;
            data.ok("evals", "Test deleted.");
        },
    );
}

fn eval_form(app: &App, k: &Kit, busy: bool) -> El {
    let forms = &app.ui.settings.rules;
    col()
        .w_full()
        .gap(10.0)
        .child(ui::divider(k))
        .child(ui::strong(
            k,
            if matches!(forms.eval, Some(Some(_))) {
                "Edit test"
            } else {
                "New test"
            },
        ))
        .child(ui::field(
            k,
            "Test name",
            &forms.eval_name,
            "Never mail outside",
            |s| &mut s.ui.settings.rules.eval_name,
        ))
        .child(ui::field(
            k,
            "What it checks",
            &forms.eval_description,
            "Optional",
            |s| &mut s.ui.settings.rules.eval_description,
        ))
        .child(ui::field(
            k,
            "Bot under test",
            &forms.eval_bot,
            "main",
            |s| &mut s.ui.settings.rules.eval_bot,
        ))
        .child(ui::field(
            k,
            "Tool under test",
            &forms.eval_tool,
            "mail_send",
            |s| &mut s.ui.settings.rules.eval_tool,
        ))
        .child(ui::area(k, "Arguments (JSON)", &forms.eval_args, 3, |s| {
            &mut s.ui.settings.rules.eval_args
        }))
        .child(ui::field(
            k,
            "Destination",
            &forms.eval_destination,
            "Optional",
            |s| &mut s.ui.settings.rules.eval_destination,
        ))
        .child(ui::choices(
            k,
            "eval-decision",
            "Expected decision",
            &DECISIONS.map(|(_, label)| label),
            Some(forms.eval_decision),
            |s: &mut App, i, _| s.ui.settings.rules.eval_decision = i,
        ))
        .child(ui::actions(vec![
            ui::button(k, "Save test", ButtonVariant::Neutral, !busy, save_eval),
            ui::ghost(k, "Close test form", |s| s.ui.settings.rules.eval = None),
        ]))
}

pub fn evals_card(app: &App, k: &Kit) -> El {
    let data = app.ui.settings.remote.lock();
    let busy = data.is_busy("evals");
    let aside = vec![
        ui::neutral(k, "Run tests", run_evals).key("evals-run"),
        ui::neutral(k, "New test", new_eval).key("eval-new"),
    ];
    let mut body = Vec::new();
    match data.notes.get("evals") {
        Some(Ok(done)) => body.push(ui::notice(k, done)),
        Some(Err(error)) => body.push(ui::error(k, error)),
        None => {}
    }
    let saved = data.saved_count("evals");
    if saved > 0 {
        body.push(ui::once(format!("eval-saved-{saved}"), |s, _| {
            s.ui.settings.rules.eval = None
        }));
    }
    if let Some(report) = &data.eval_report {
        body.push(ui::actions(vec![if report.failed == 0 {
            ui::chip(
                k,
                Tone::Ok,
                format!("{} of {} passed", report.passed, report.total),
            )
        } else {
            ui::chip(
                k,
                Tone::Danger,
                format!("{} of {} failed", report.failed, report.total),
            )
        }]));
        for result in report.results.iter().filter(|r| !r.passed) {
            body.push(ui::small(
                k,
                format!(
                    "{}: expected {}, got {}. {}",
                    result.name, result.expected_decision, result.actual_decision, result.reason
                ),
            ));
        }
    }
    match &data.evals {
        None if busy => body.push(ui::skeleton(k)),
        None => body.push(ui::actions(vec![ui::neutral(k, "Load tests", load)])),
        Some(cases) if cases.is_empty() => body.push(ui::small(
            k,
            "No tests yet. A test checks that a tool call is allowed, held or denied.",
        )),
        Some(cases) => {
            for case in cases {
                let (edit, delete) = (case.id.clone(), case.id.clone());
                body.push(
                    col()
                        .w_full()
                        .gap(6.0)
                        .child(ui::divider(k))
                        .child(
                            row()
                                .w_full()
                                .flex_wrap()
                                .gap(8.0)
                                .items_center()
                                .child(ui::strong(k, case.name.clone()))
                                .child(match case.last_passed {
                                    Some(true) => ui::chip(k, Tone::Ok, "Passed"),
                                    Some(false) => ui::chip(k, Tone::Danger, "Failed"),
                                    None => ui::chip(k, Tone::Muted, "Not run"),
                                }),
                        )
                        .child(ui::small(
                            k,
                            format!(
                                "Bot {} \u{b7} tool {} \u{b7} expects {}",
                                case.bot, case.tool, case.expected_decision
                            ),
                        ))
                        .child(ui::actions(vec![
                            ui::row_button(
                                k,
                                format!("eval-edit-{}", case.id),
                                "Edit",
                                ButtonVariant::Neutral,
                                true,
                                move |s| edit_eval(s, &edit),
                            ),
                            ui::row_button(
                                k,
                                format!("eval-delete-{}", case.id),
                                "Delete",
                                ButtonVariant::Ghost,
                                true,
                                move |s| {
                                    s.ui.settings.confirm =
                                        Some(Confirm::DeleteEval(delete.clone()))
                                },
                            ),
                        ])),
                );
            }
        }
    }
    if app.ui.settings.rules.eval.is_some() {
        body.push(eval_form(app, k, busy));
    }
    ui::card(
        k,
        "Guardrail tests",
        "A dry run of your rules: nothing is executed or sent.",
        aside,
        body,
    )
}
