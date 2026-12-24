//! The weekly review queue: memories that may be contradicted, duplicated or
//! long unchecked. `Session` has no method for it, so each request runs on its
//! own thread and the view reads the shared result.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use rune::{Cx, El, TextEdit, Tx, col, el, row, text};
use rune_kit::{Badge, BadgeVariant, Button, ButtonVariant, Kit, TextArea};
use serabot_desktop::memory_review_view::{self as api, ReviewRow};
use serabot_desktop::worker::Credentials;

use crate::app::pages::logs::wake_in;
use crate::app::{App, widgets};

#[derive(Default)]
struct Data {
    rows: Vec<ReviewRow>,
    loaded: bool,
    busy: bool,
    error: Option<String>,
    /// Bumps after each change the server accepted: the list below reloads.
    changes: u64,
}

#[derive(Default)]
pub struct Review {
    data: Arc<Mutex<Data>>,
    pub collapsed: bool,
    pub editing: Option<String>,
    pub edit: TextEdit,
    /// The memory whose removal is waiting for a yes.
    pub confirm: Option<String>,
}

type Job = Box<dyn FnOnce(&Credentials) -> Result<(), String> + Send>;

fn lock(data: &Mutex<Data>) -> MutexGuard<'_, Data> {
    data.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Review {
    pub fn loaded(&self) -> bool {
        lock(&self.data).loaded
    }

    /// `(to review, conflicts)` once the queue has been read.
    pub fn counts(&self) -> Option<(usize, usize)> {
        let data = lock(&self.data);
        (data.loaded && data.error.is_none()).then(|| api::review_counts(&data.rows))
    }

    pub fn preload(&mut self, rows: Vec<ReviewRow>) {
        let mut data = lock(&self.data);
        data.rows = rows;
        data.loaded = true;
    }

    pub fn fail(&mut self, message: String) {
        let mut data = lock(&self.data);
        data.error = Some(message);
        data.loaded = true;
    }

    /// Reads the queue, after `before` (a change) succeeds.
    fn run(&self, creds: Option<Arc<Credentials>>, before: Option<Job>) {
        let Some(creds) = creds else {
            let mut data = lock(&self.data);
            data.error = Some("Not connected to the server.".into());
            data.loaded = true;
            return;
        };
        lock(&self.data).busy = true;
        let shared = Arc::clone(&self.data);
        let spawned = std::thread::Builder::new()
            .name("serabot-rune-review".into())
            .spawn(move || {
                let changed = before.map(|job| job(&creds));
                let result = match changed {
                    Some(Err(message)) => Err(message),
                    other => {
                        api::get_review(&creds).map(|value| (api::rows(&value), other.is_some()))
                    }
                };
                let mut data = lock(&shared);
                data.busy = false;
                data.loaded = true;
                match result {
                    Ok((rows, changed)) => {
                        data.rows = rows;
                        data.error = None;
                        data.changes += u64::from(changed);
                    }
                    Err(message) => data.error = Some(message),
                }
            });
        if spawned.is_err() {
            let mut data = lock(&self.data);
            data.busy = false;
            data.error = Some("Could not start the request.".into());
        }
    }

    pub fn load(&self, creds: Option<Arc<Credentials>>) {
        self.run(creds, None);
    }

    fn act(&self, creds: Option<Arc<Credentials>>, id: String, action: String) {
        self.run(
            creds,
            Some(Box::new(move |c: &Credentials| {
                api::act(c, &id, &action).map(|_| ())
            })),
        );
    }

    fn save(&self, creds: Option<Arc<Credentials>>, id: String, content: String) {
        self.run(
            creds,
            Some(Box::new(move |c: &Credentials| {
                api::edit(c, &id, &content).map(|_| ())
            })),
        );
    }

    pub fn wake(&self, cx: &Cx<App>) {
        if lock(&self.data).busy {
            wake_in(cx, 150);
        }
    }

    /// An invisible element that reloads the memory list once per change.
    pub fn reload_marker(&self) -> Option<El> {
        let changes = lock(&self.data).changes;
        (changes > 0).then(|| {
            el().key(format!("review-change-{changes}"))
                .on_mount(|s: &mut App, _: &mut Tx| s.session.load_memories())
        })
    }
}

pub fn sample() -> Vec<ReviewRow> {
    vec![
        ReviewRow {
            id: "r1".into(),
            content: "The office closes at 17:00 on Fridays.".into(),
            reason: "contradicted".into(),
            reason_label: api::reason_label("contradicted"),
            detail: "A newer note says 18:00.".into(),
            merge_target: None,
        },
        ReviewRow {
            id: "r2".into(),
            content: "Send invoices on the first working day.".into(),
            reason: "duplicate".into(),
            reason_label: api::reason_label("duplicate"),
            detail: String::new(),
            merge_target: Some((
                "m1".into(),
                "Invoices go out on the first working day.".into(),
            )),
        },
    ]
}

pub fn card(s: &App, k: &Kit) -> El {
    let review = &s.ui.memory.review;
    let data = lock(&review.data);
    let rows = data.rows.clone();
    let (loaded, busy, error) = (data.loaded, data.busy, data.error.clone());
    drop(data);

    let (total, conflicts) = api::review_counts(&rows);
    let clear = loaded && rows.is_empty() && error.is_none();
    let summary = if !loaded {
        "Checking recent facts for contradictions, duplicates, or old items.".to_owned()
    } else if clear {
        "All caught up. SeraBot checks again every week.".to_owned()
    } else {
        api::summary(total)
    };
    let mut head = row().w_full().items_center().gap(8.0).child(
        col()
            .grow(1.0)
            .min_w(0.0)
            .gap(2.0)
            .child(widgets::section_title(k, "Weekly memory review"))
            .child(widgets::muted(k, &summary)),
    );
    if conflicts > 0 {
        head = head.child(
            Badge::new(format!(
                "{conflicts} conflict{}",
                if conflicts == 1 { "" } else { "s" }
            ))
            .variant(BadgeVariant::Warning)
            .build(k),
        );
    }
    if total > 0 {
        head = head.child(
            Badge::new(format!("{total} to review"))
                .variant(BadgeVariant::Accent)
                .build(k),
        );
    }
    head = head.child(
        Button::new("Check again")
            .variant(ButtonVariant::Ghost)
            .disabled(busy)
            .on_press(|s: &mut App| {
                let creds = s.session.credentials.clone();
                s.ui.memory.review.load(creds);
            })
            .build(k),
    );
    if loaded && !rows.is_empty() {
        head = head.child(
            Button::new(if review.collapsed {
                "Show items"
            } else {
                "Collapse"
            })
            .variant(ButtonVariant::Ghost)
            .on_press(|s: &mut App| {
                s.ui.memory.review.collapsed = !s.ui.memory.review.collapsed;
            })
            .build(k),
        );
    }
    let mut children = vec![head];
    if let Some(message) = error {
        children.push(
            text(format!("The review could not finish. {message}"))
                .font(k.ty.ui)
                .color(k.c.danger.fg)
                .role("alert")
                .wrap(),
        );
    }
    if !review.collapsed {
        for item in &rows {
            children.push(item_row(s, k, item, busy));
        }
    }
    widgets::panel(k, children)
}

fn item_row(s: &App, k: &Kit, item: &ReviewRow, busy: bool) -> El {
    let review = &s.ui.memory.review;
    let id = item.id.clone();
    let variant = match item.reason.as_str() {
        "contradicted" => BadgeVariant::Warning,
        "duplicate" => BadgeVariant::Accent,
        _ => BadgeVariant::Neutral,
    };
    let mut why = row()
        .w_full()
        .items_center()
        .gap(8.0)
        .child(Badge::new(item.reason_label).variant(variant).build(k));
    if !item.detail.is_empty() {
        why = why.child(
            text(item.detail.clone())
                .font(k.ty.small)
                .color(k.c.text_muted)
                .wrap()
                .grow(1.0)
                .min_w(0.0),
        );
    }
    let mut block = col()
        .key(format!("review-{id}"))
        .w_full()
        .gap(6.0)
        .pt(4.0)
        .child(el().w_full().h(1.0).fill(k.c.border_weak))
        .child(why);

    if review.editing.as_deref() == Some(id.as_str()) {
        let save = id.clone();
        return block
            .child(
                TextArea::new(&review.edit)
                    .label("New wording")
                    .return_inserts_newline(true)
                    .on_edit(|s: &mut App| &mut s.ui.memory.review.edit)
                    .build(k),
            )
            .child(
                row()
                    .gap(8.0)
                    .child(
                        Button::new("Save")
                            .variant(ButtonVariant::Neutral)
                            .disabled(busy || review.edit.text.trim().is_empty())
                            .on_press(move |s: &mut App| {
                                let creds = s.session.credentials.clone();
                                let content = s.ui.memory.review.edit.text.clone();
                                s.ui.memory.review.editing = None;
                                s.ui.memory.review.save(creds, save.clone(), content);
                            })
                            .build(k)
                            .key(format!("review-save-{id}")),
                    )
                    .child(
                        Button::new("Cancel")
                            .variant(ButtonVariant::Ghost)
                            .on_press(|s: &mut App| s.ui.memory.review.editing = None)
                            .build(k)
                            .key(format!("review-cancel-{id}")),
                    ),
            );
    }

    block = block.child(
        text(item.content.clone())
            .font(k.ty.body)
            .color(k.c.text_base)
            .wrap(),
    );
    if let Some((_, similar)) = &item.merge_target {
        block = block.child(widgets::muted(k, &format!("Similar fact: {similar}")));
    }

    if review.confirm.as_deref() == Some(id.as_str()) {
        let delete = id.clone();
        return block.child(
            row()
                .items_center()
                .gap(8.0)
                .child(
                    text("Delete this memory?")
                        .font(k.ty.small_medium)
                        .color(k.c.text_base),
                )
                .child(
                    Button::new("Confirm delete")
                        .variant(ButtonVariant::Danger)
                        .disabled(busy)
                        .on_press(move |s: &mut App| {
                            let creds = s.session.credentials.clone();
                            s.ui.memory.review.confirm = None;
                            s.ui.memory
                                .review
                                .act(creds, delete.clone(), "delete".into());
                        })
                        .build(k)
                        .key(format!("review-confirm-{id}")),
                )
                .child(
                    Button::new("Cancel")
                        .variant(ButtonVariant::Ghost)
                        .on_press(|s: &mut App| s.ui.memory.review.confirm = None)
                        .build(k)
                        .key(format!("review-no-{id}")),
                ),
        );
    }

    let keep = id.clone();
    let edit = id.clone();
    let content = item.content.clone();
    let ask = id.clone();
    let mut actions = row()
        .gap(8.0)
        .child(
            Button::new("Keep")
                .variant(ButtonVariant::Neutral)
                .disabled(busy)
                .on_press(move |s: &mut App| {
                    let creds = s.session.credentials.clone();
                    s.ui.memory.review.act(creds, keep.clone(), "keep".into());
                })
                .build(k)
                .key(format!("review-keep-{id}")),
        )
        .child(
            Button::new("Edit")
                .variant(ButtonVariant::Ghost)
                .disabled(busy)
                .on_press(move |s: &mut App| {
                    s.ui.memory.review.edit = TextEdit::new(content.clone());
                    s.ui.memory.review.editing = Some(edit.clone());
                })
                .build(k)
                .key(format!("review-edit-{id}")),
        );
    if let Some((target, _)) = item.merge_target.clone() {
        let merge = id.clone();
        actions = actions.child(
            Button::new("Merge")
                .variant(ButtonVariant::Ghost)
                .help("Delete this one and keep the similar memory")
                .disabled(busy)
                .on_press(move |s: &mut App| {
                    let creds = s.session.credentials.clone();
                    s.ui.memory
                        .review
                        .act(creds, merge.clone(), api::merge_action(&target));
                })
                .build(k)
                .key(format!("review-merge-{id}")),
        );
    }
    actions = actions.child(
        Button::new("Delete")
            .variant(ButtonVariant::Ghost)
            .disabled(busy)
            .on_press(move |s: &mut App| s.ui.memory.review.confirm = Some(ask.clone()))
            .build(k)
            .key(format!("review-delete-{id}")),
    );
    block.child(actions)
}
