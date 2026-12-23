//! The "new automation" dialog: a routine (a standard slot or a custom one)
//! or a monitoring feed.

use rune::{El, TextEdit, col, row};
use rune_kit::{
    Button, ButtonVariant, Dialog, Kit, Menu, MenuItem, MenuState, SegmentedControl, TextArea,
    TextInput,
};
use serabot_desktop::CustomRoutineBody;
use serabot_desktop::workflows::{self, member_routine_slots};

use super::routines::{half, labelled};
use super::{Selected, TIMEZONE_PRESETS, remote, shared, timezone_of};
use crate::app::{App, icons};

/// The slot choice that means "a routine of my own".
const CUSTOM: &str = "";

const WEEKDAYS: [(&str, &str); 7] = [
    ("mon", "Mon"),
    ("tue", "Tue"),
    ("wed", "Wed"),
    ("thu", "Thu"),
    ("fri", "Fri"),
    ("sat", "Sat"),
    ("sun", "Sun"),
];

const CADENCES: [(&str, &str); 4] = [
    ("daily", "Daily"),
    ("weekdays", "Weekdays"),
    ("weekly", "Weekly"),
    ("interval", "Interval"),
];

pub struct Form {
    pub feed: bool,
    pub slot: String,
    pub slug: TextEdit,
    pub cadence: &'static str,
    pub days: Vec<String>,
    pub interval: TextEdit,
    pub bot: String,
    pub label: TextEdit,
    pub time: TextEdit,
    pub timezone: TextEdit,
    pub prompt: TextEdit,
    pub feed_name: TextEdit,
    pub feed_url: TextEdit,
    pub error: Option<String>,
    pub slot_menu: MenuState,
    pub bot_menu: MenuState,
    pub tz_menu: MenuState,
}

impl Form {
    fn custom(&self) -> bool {
        self.slot == CUSTOM
    }
}

/// The standard slots nothing is scheduled in yet.
pub(super) fn free_slots(s: &App) -> Vec<String> {
    let routines = &s.session.state.workflows.routines;
    member_routine_slots()
        .into_iter()
        .filter(|slot| !routines.iter().any(|r| &r.name == slot))
        .collect()
}

pub(super) fn open(s: &mut App, feed: bool) {
    let timezone = timezone_of(&s.session.state.workflows);
    let slot = free_slots(s).into_iter().next().unwrap_or_default();
    s.ui.workflows.remote.lock().save_error = None;
    s.ui.workflows.create = Some(Form::new(feed, slot, timezone));
}

impl Form {
    fn new(feed: bool, slot: String, timezone: String) -> Self {
        Self {
            feed,
            slot,
            slug: TextEdit::default(),
            cadence: "daily",
            days: vec!["mon".to_owned()],
            interval: TextEdit::new("60"),
            bot: "main".to_owned(),
            label: TextEdit::default(),
            time: TextEdit::new("08:00"),
            timezone: TextEdit::new(timezone),
            prompt: TextEdit::default(),
            feed_name: TextEdit::default(),
            feed_url: TextEdit::default(),
            error: None,
            slot_menu: MenuState::default(),
            bot_menu: MenuState::default(),
            tz_menu: MenuState::default(),
        }
    }
}

/// The form, for the handlers that only run while it is open.
fn form(s: &mut App) -> &mut Form {
    s.ui.workflows
        .create
        .get_or_insert_with(|| Form::new(false, String::new(), "UTC".into()))
}

/// What the routine form holds, or the first thing wrong with it.
enum Ready {
    Slot {
        slot: String,
        time: String,
        tz: String,
        label: String,
        prompt: String,
    },
    Custom {
        name: String,
        body: CustomRoutineBody,
    },
}

fn check(f: &Form) -> Result<Ready, &'static str> {
    let tz = f.timezone.text.trim().to_owned();
    let label = f.label.text.trim().to_owned();
    let prompt = f.prompt.text.trim().to_owned();
    let time = f.time.text.trim().to_owned();
    if !tz.is_empty() && !workflows::is_valid_timezone_name(&tz) {
        return Err("Enter a valid IANA time zone with no spaces.");
    }
    if !f.custom() {
        if !time.is_empty() && !workflows::is_valid_routine_time(&time) {
            return Err("Enter a valid 24-hour time (HH:MM).");
        }
        if label.chars().count() > 120 || prompt.chars().count() > 240 {
            return Err("The name can be 120 characters at most and the instructions 240.");
        }
        return Ok(Ready::Slot {
            slot: f.slot.clone(),
            time,
            tz,
            label,
            prompt,
        });
    }
    let raw = f.slug.text.trim();
    let slug = raw.strip_prefix("custom_").unwrap_or(raw);
    let slug_ok = (2..=48).contains(&slug.len())
        && slug
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-');
    if !slug_ok {
        return Err("The short name must be 2 to 48 of a to z, 0 to 9, _ or -.");
    }
    if prompt.is_empty() || prompt.chars().count() > 2000 {
        return Err("A custom routine needs instructions (1 to 2000 characters).");
    }
    if f.cadence != "interval" && !workflows::is_valid_routine_time(&time) {
        return Err("Enter a valid 24-hour time (HH:MM).");
    }
    let interval = if f.cadence == "interval" {
        let minutes = f.interval.text.trim().parse::<i64>().unwrap_or(0);
        if !(15..=10_080).contains(&minutes) {
            return Err("The interval must be between 15 and 10080 minutes.");
        }
        Some(minutes)
    } else {
        None
    };
    Ok(Ready::Custom {
        name: format!("custom_{slug}"),
        body: CustomRoutineBody {
            enabled: Some(true),
            kind: Some(f.cadence.to_owned()),
            time: (f.cadence != "interval").then_some(time),
            timezone: (!tz.is_empty()).then_some(tz),
            days: (f.cadence == "weekly").then(|| f.days.clone()),
            interval_minutes: interval,
            label: (!label.is_empty()).then_some(label),
            prompt: Some(prompt),
            bot: Some(f.bot.clone()),
        },
    })
}

fn submit(s: &mut App) {
    let Some(f) = s.ui.workflows.create.as_mut() else {
        return;
    };
    f.error = None;
    if f.feed {
        let name = f.feed_name.text.trim().to_owned();
        let url = f.feed_url.text.trim().to_owned();
        if name.is_empty() {
            f.error = Some("Enter a feed name.".into());
        } else if !workflows::is_valid_feed_url(&url) {
            f.error = Some("Enter a valid http:// or https:// feed URL.".into());
        } else {
            s.session.add_feed(name.clone(), url);
            s.ui.workflows.create = None;
            s.ui.workflows.selected = Some(Selected::Source(name));
        }
        return;
    }
    match check(f) {
        Err(message) => f.error = Some(message.to_owned()),
        Ok(Ready::Slot {
            slot,
            time,
            tz,
            label,
            prompt,
        }) => {
            s.session.update_routine(
                slot.clone(),
                Some(true),
                (!time.is_empty()).then_some(time),
                (!tz.is_empty()).then_some(tz),
                (!label.is_empty()).then_some(label),
                (!prompt.is_empty()).then_some(prompt),
            );
            s.ui.workflows.create = None;
            s.ui.workflows.selected = Some(Selected::Routine(slot));
        }
        Ok(Ready::Custom { name, body }) => {
            let creds = s.session.credentials.clone();
            s.ui.workflows.remote.save_routine(creds, name, body);
        }
    }
}

fn menu_button(k: &Kit, label: String, key: &str) -> El {
    Button::new(label)
        .variant(ButtonVariant::Neutral)
        .trailing(rune::icon(&icons::CHEVRON_DOWN, 14.0))
        .build(k)
        .key(key.to_owned())
}

pub(super) fn dialog(
    s: &App,
    k: &Kit,
    f: &Form,
    data: &remote::Data,
    layer: &mut Vec<El>,
) {
    let mut menus = Vec::new();
    let mut body = col()
        .w_full()
        .gap(12.0)
        .px(16.0)
        .py(8.0)
        .child(
            SegmentedControl::new(
                &["Scheduled routine", "RSS feed source"],
                Some(usize::from(f.feed)),
            )
            .key("create-kind")
            .label("Automation type")
            .fit()
            .on_pick(|s: &mut App, i, _| {
                let f = form(s);
                f.feed = i == 1;
                f.error = None;
            })
            .build(k),
        );
    body = if f.feed {
        feed_fields(k, f, body)
    } else {
        routine_fields(s, k, f, body, &mut menus)
    };
    if let Some(error) = f.error.as_ref().or(data.save_error.as_ref()) {
        body = body.child(shared::error_line(k, error));
    }
    let confirm = if f.feed {
        "Add feed"
    } else if data.busy > 0 {
        "Creating"
    } else {
        "Create routine"
    };
    Dialog::new("wf-create", "New automation")
        .description("Schedule a recurring routine for a bot, or add an RSS feed to watch.")
        .width(560.0)
        .height(560.0)
        .open(true)
        .on_close(|s: &mut App| s.ui.workflows.create = None)
        .child(body)
        .footer(shared::footer(vec![
            shared::ghost(k, "Cancel", |s| s.ui.workflows.create = None),
            Button::new(confirm)
                .variant(ButtonVariant::Submit)
                .disabled(!f.feed && data.busy > 0)
                .on_press(submit)
                .build(k)
                .key("create-submit"),
        ]))
        .build(k, layer);
    layer.extend(menus);
}

fn feed_fields(k: &Kit, f: &Form, body: El) -> El {
    body.child(labelled(
        k,
        "Feed name",
        TextInput::new(&f.feed_name)
            .placeholder("e.g. Public tenders")
            .label("Feed name")
            .width(None)
            .on_edit(|s: &mut App| &mut form(s).feed_name)
            .build(k)
            .key("feed-name"),
        "A short unique label for your RSS or Atom source.",
    ))
    .child(labelled(
        k,
        "Feed URL",
        TextInput::new(&f.feed_url)
            .placeholder("https://example.invalid/feed.xml")
            .label("Feed URL")
            .width(None)
            .on_edit(|s: &mut App| &mut form(s).feed_url)
            .on_submit(|s: &mut App, _| submit(s))
            .build(k)
            .key("feed-url"),
        "Must start with http:// or https://.",
    ))
}

fn routine_fields(s: &App, k: &Kit, f: &Form, mut body: El, menus: &mut Vec<El>) -> El {
    let custom = f.custom();
    let slot_label = if custom {
        "Custom recurring routine".to_owned()
    } else {
        workflows::slot_display_label(&f.slot)
    };
    let mut menu = Menu::new("slot-menu")
        .trigger(menu_button(k, slot_label, "slot-trigger"))
        .open_state(&f.slot_menu, |a: &mut App| &mut form(a).slot_menu);
    let choices = std::iter::once((CUSTOM.to_owned(), "Custom recurring routine".to_owned()))
        .chain(free_slots(s).into_iter().map(|slot| {
            let label = workflows::slot_display_label(&slot);
            (slot, label)
        }));
    for (value, label) in choices {
        menu = menu.item(
            MenuItem::new(label)
                .radio(f.slot == value)
                .on_select(move |s: &mut App| {
                    let f = form(s);
                    f.slot = value.clone();
                    f.error = None;
                }),
        );
    }
    body = body.child(labelled(k, "Routine type", menu.build(k, menus), ""));

    if custom {
        let bots: Vec<(String, String)> = if s.session.state.listed_bots.is_empty() {
            vec![("main".to_owned(), "Main".to_owned())]
        } else {
            s.session
                .state
                .listed_bots
                .iter()
                .map(|b| (b.id.clone(), s.session.bot_display_name(&b.id)))
                .collect()
        };
        let current = bots
            .iter()
            .find(|(id, _)| *id == f.bot)
            .map_or_else(|| f.bot.clone(), |(_, name)| name.clone());
        let mut bot_menu = Menu::new("bot-menu")
            .trigger(menu_button(k, current, "bot-trigger"))
            .open_state(&f.bot_menu, |a: &mut App| &mut form(a).bot_menu);
        for (id, name) in bots {
            bot_menu = bot_menu.item(
                MenuItem::new(format!("{name} ({id})"))
                    .radio(f.bot == id)
                    .on_select(move |s: &mut App| form(s).bot = id.clone()),
            );
        }
        body = body
            .child(
                row()
                    .w_full()
                    .items_start()
                    .gap(12.0)
                    .child(half(labelled(
                        k,
                        "Short name",
                        TextInput::new(&f.slug)
                            .placeholder("weekly_digest")
                            .label("Short name")
                            .width(None)
                            .on_edit(|s: &mut App| &mut form(s).slug)
                            .build(k)
                            .key("slug"),
                        "2 to 48 of a to z, 0 to 9, _ or -.",
                    )))
                    .child(half(labelled(
                        k,
                        "Target bot",
                        bot_menu.build(k, menus),
                        "",
                    ))),
            )
            .child(labelled(
                k,
                "Schedule",
                SegmentedControl::new(
                    &CADENCES.map(|(_, label)| label),
                    CADENCES.iter().position(|(v, _)| *v == f.cadence),
                )
                .key("cadence")
                .label("Schedule")
                .fit()
                .on_pick(|s: &mut App, i, _| {
                    let f = form(s);
                    f.cadence = CADENCES[i].0;
                    f.error = None;
                })
                .build(k),
                "",
            ));
    }
    if custom && f.cadence == "weekly" {
        let mut days = row().w_full().gap(4.0);
        for (code, label) in WEEKDAYS {
            let on = f.days.iter().any(|d| d == code);
            days = days.child(
                Button::new(label)
                    .variant(if on {
                        ButtonVariant::Neutral
                    } else {
                        ButtonVariant::Ghost
                    })
                    .on_press(move |s: &mut App| {
                        let days = &mut form(s).days;
                        match days.iter().position(|d| d == code) {
                            // At least one day stays chosen.
                            Some(at) if days.len() > 1 => {
                                days.remove(at);
                            }
                            Some(_) => {}
                            None => days.push(code.to_owned()),
                        }
                    })
                    .build(k)
                    .a11y_selected(on)
                    .key(format!("day-{code}")),
            );
        }
        body = body.child(labelled(k, "Days of the week", days, "Highlighted days run."));
    }

    let time_field = if custom && f.cadence == "interval" {
        labelled(
            k,
            "Repeat every (minutes)",
            TextInput::new(&f.interval)
                .label("Repeat every, in minutes")
                .width(None)
                .on_edit(|s: &mut App| &mut form(s).interval)
                .build(k)
                .key("interval"),
            "15 to 10080.",
        )
    } else {
        labelled(
            k,
            "Run time (24h)",
            TextInput::new(&f.time)
                .placeholder("08:00")
                .label("Run time")
                .width(None)
                .on_edit(|s: &mut App| &mut form(s).time)
                .build(k)
                .key("time"),
            "HH:MM in the chosen time zone.",
        )
    };
    let mut tz_menu = Menu::new("tz-menu")
        .trigger(menu_button(k, "Presets".to_owned(), "tz-trigger"))
        .open_state(&f.tz_menu, |a: &mut App| &mut form(a).tz_menu);
    for tz in TIMEZONE_PRESETS {
        tz_menu = tz_menu.item(
            MenuItem::new(tz)
                .radio(f.timezone.text == tz)
                .on_select(move |s: &mut App| form(s).timezone = TextEdit::new(tz)),
        );
    }
    body = body
        .child(
            row()
                .w_full()
                .items_start()
                .gap(12.0)
                .child(half(labelled(
                    k,
                    "Display name (optional)",
                    TextInput::new(&f.label)
                        .placeholder("e.g. Daily market radar")
                        .label("Display name")
                        .width(None)
                        .on_edit(|s: &mut App| &mut form(s).label)
                        .build(k)
                        .key("display-name"),
                    "Shown instead of the slot id.",
                )))
                .child(half(time_field)),
        )
        .child(labelled(
            k,
            "IANA time zone",
            row()
                .w_full()
                .items_center()
                .gap(8.0)
                .child(
                    col().grow(1.0).min_w(0.0).child(
                        TextInput::new(&f.timezone)
                            .placeholder("Europe/Paris")
                            .label("IANA time zone")
                            .width(None)
                            .on_edit(|s: &mut App| &mut form(s).timezone)
                            .build(k)
                            .key("timezone"),
                    ),
                )
                .child(tz_menu.build(k, menus)),
            "",
        ));
    body.child(labelled(
        k,
        if custom {
            "Instructions (required)"
        } else {
            "Instructions (optional)"
        },
        TextArea::new(&f.prompt)
            .placeholder("Summarize key updates and highlight deadlines")
            .label("Instructions")
            .width(None)
            .auto_grow(3, 6)
            .on_edit(|s: &mut App| &mut form(s).prompt)
            .build(k)
            .key("prompt"),
        if custom {
            "Up to 2000 characters."
        } else {
            "Up to 240 characters."
        },
    ))
}
