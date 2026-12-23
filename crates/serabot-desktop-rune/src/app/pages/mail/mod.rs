//! Mail: folders, the message list and the reader, over the member's own
//! SMTP and IMAP account.
//!
//! Session has no mail state, so the page keeps it here and runs its own
//! requests ([`jobs`]). Everything a message contains is untrusted and is only
//! ever drawn as text: no HTML is rendered and nothing remote is loaded.

mod actions;
mod compose;
mod jobs;
mod list;
mod logic;
#[cfg(test)]
mod logic_tests;
mod reader;
mod scenes;
mod settings;
#[cfg(test)]
mod tests;

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use rune::{Cx, El, TextEdit, Tx, col, el, row, text};
use rune_kit::{Button, ButtonVariant, Dialog, IconButton, Kit};
use serabot_desktop::mail_view::{MAIL_SHORTCUTS, Selection};
use serabot_desktop::session::Section;
use serabot_desktop::worker::Credentials;
use serabot_desktop::{
    MailMessageInfo, MailSnoozeItem, MailStatus, SavedMailSearch, ScheduledMailItem,
};

use crate::app::{App, icons, theme, widgets};
pub use scenes::SCENES;

use logic::{MailFilter, Seed};

const SCHEDULED: &str = "__scheduled__";
const SNOOZED: &str = "__snoozed__";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sheet {
    Shortcuts,
    Signature,
    Sender,
}

pub struct State {
    /// The sign-in the data below was loaded with. Another one starts over.
    owner: Option<Arc<Credentials>>,
    jobs: jobs::Jobs,
    pumps: u64,
    status: Option<MailStatus>,
    status_error: Option<String>,
    account: Option<String>,
    folder: String,
    folders: Vec<String>,
    messages: Vec<MailMessageInfo>,
    selected: Option<MailMessageInfo>,
    loading_list: bool,
    loading_reader: bool,
    opening: Option<u32>,
    generation: u64,
    error: Option<String>,
    filter: MailFilter,
    search: TextEdit,
    active_search: String,
    saved: Vec<SavedMailSearch>,
    search_help: bool,
    conversations: bool,
    expanded: BTreeSet<String>,
    compact: bool,
    selection: Selection,
    /// The folder column as a dialog, for narrow windows.
    show_folders: bool,
    ask_open: bool,
    move_open: bool,
    unsubscribe_confirm: bool,
    undo: Option<actions::UndoEntry>,
    pending: Option<actions::Pending>,
    defer_seq: u64,
    snooze_for: Option<Vec<u32>>,
    snooze_custom: TextEdit,
    scheduled: Vec<ScheduledMailItem>,
    scheduled_open: Option<String>,
    reschedule_open: bool,
    reschedule: TextEdit,
    snoozed: Vec<MailSnoozeItem>,
    sheet: Option<Sheet>,
    compose: Option<compose::Compose>,
    signature: settings::SignatureForm,
    sender: settings::SenderForm,
}

impl Default for State {
    fn default() -> Self {
        Self {
            owner: None,
            jobs: jobs::Jobs::default(),
            pumps: 0,
            status: None,
            status_error: None,
            account: None,
            folder: "INBOX".to_owned(),
            folders: vec!["INBOX".to_owned()],
            messages: Vec::new(),
            selected: None,
            loading_list: false,
            loading_reader: false,
            opening: None,
            generation: 0,
            error: None,
            filter: MailFilter::All,
            search: TextEdit::default(),
            active_search: String::new(),
            saved: Vec::new(),
            search_help: false,
            conversations: true,
            expanded: BTreeSet::new(),
            compact: false,
            selection: Selection::default(),
            show_folders: false,
            ask_open: false,
            move_open: false,
            unsubscribe_confirm: false,
            undo: None,
            pending: None,
            defer_seq: 0,
            snooze_for: None,
            snooze_custom: TextEdit::default(),
            scheduled: Vec::new(),
            scheduled_open: None,
            reschedule_open: false,
            reschedule: TextEdit::default(),
            snoozed: Vec::new(),
            sheet: None,
            compose: None,
            signature: settings::SignatureForm::default(),
            sender: settings::SenderForm::default(),
        }
    }
}

impl State {
    fn has_mailbox(&self) -> bool {
        self.status
            .as_ref()
            .is_some_and(|s| s.connected || !s.accounts.is_empty())
    }
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

/// Minutes east of UTC on this computer's clock.
fn offset_min() -> i64 {
    i64::from(rune::time::LocalTime::at(now() * 1000).offset) / 60
}

// ---------------------------------------------------------------- pump ----

/// Drops another sign-in's mail and loads this one's.
fn sync_owner(app: &mut App) -> bool {
    let creds = app.session.credentials.clone();
    let same = match (&app.ui.mail.owner, &creds) {
        (Some(a), Some(b)) => Arc::ptr_eq(a, b),
        (None, None) => true,
        _ => false,
    };
    if same {
        return false;
    }
    let pumps = app.ui.mail.pumps;
    app.ui.mail = State {
        owner: creds,
        pumps,
        ..State::default()
    };
    true
}

/// The page came into view.
fn mounted(app: &mut App, tx: &mut Tx) {
    sync_owner(app);
    if app.session.credentials.is_some() {
        jobs::drain(app, tx);
        actions::enter(app);
    }
    tx.focus("mail-root", false);
}

fn needs_pump(s: &App) -> bool {
    let m = &s.ui.mail;
    let owner_changed = match (&m.owner, &s.session.credentials) {
        (Some(a), Some(b)) => !Arc::ptr_eq(a, b),
        (None, None) => false,
        _ => true,
    };
    owner_changed
        || m.jobs.ready()
        || s.session.mail_compose_request
        || m.undo.as_ref().is_some_and(|u| u.until <= Instant::now())
        || m.compose.as_ref().is_some_and(compose::Compose::save_due)
}

/// Applies answers and timers. Runs on the UI thread.
fn pump(app: &mut App, tx: &mut Tx) {
    if sync_owner(app) && app.session.credentials.is_some() {
        actions::enter(app);
    }
    app.ui.mail.pumps += 1;
    jobs::drain(app, tx);
    let m = &mut app.ui.mail;
    if m.undo.as_ref().is_some_and(|u| u.until <= Instant::now()) {
        // A deferred action keeps its own timer; only the bar goes.
        m.undo = None;
    }
    if app.ui.mail.compose.as_ref().is_some_and(compose::Compose::save_due) {
        compose::autosave(app);
    }
    if app.session.mail_compose_request {
        app.session.mail_compose_request = false;
        compose::start(app, Seed::empty());
    }
}

/// Asks for the next rebuild and, when there is work, mounts the element that
/// does it.
fn pump_element(s: &App, cx: &mut Cx<App>) -> El {
    let m = &s.ui.mail;
    let now_ms = cx.unix_ms();
    if m.jobs.busy() {
        cx.wake_at_unix(now_ms + 120);
    }
    if let Some(undo) = &m.undo {
        let left = undo.until.saturating_duration_since(Instant::now());
        cx.wake_at_unix(now_ms + left.as_millis() as i64 + 20);
    }
    if let Some(compose) = &m.compose
        && s.session.credentials.is_some()
    {
        cx.wake_at_unix(now_ms + compose.save_in_ms());
    }
    let mut pump_el = el().w(0.0).h(0.0);
    if needs_pump(s) {
        pump_el = pump_el
            .key(format!("mail-pump-{}", m.pumps))
            .on_mount(pump);
    }
    pump_el
}

// ---------------------------------------------------------------- view ----

pub fn view(s: &App, k: &Kit, cx: &mut Cx<App>, layer: &mut Vec<El>) -> El {
    let m = &s.ui.mail;
    let (width, height) = cx.window_size();
    let narrow = width < 1180.0;
    let body = if m.status.is_none() {
        checking(k, m)
    } else if !m.has_mailbox() {
        welcome(k, m)
    } else {
        let mut panes = row().w_full().grow(1.0).min_h(0.0).items_stretch();
        if !narrow {
            panes = panes
                .child(
                    widgets::scroll(k, "mail-folders", list::sidebar(k, m))
                        .w(196.0)
                        .shrink(0.0),
                )
                .child(divider(k));
        }
        panes = panes
            .child(list::pane(s, k, narrow).w(if narrow { 340.0 } else { 372.0 }))
            .child(divider(k))
            .child(reader::pane(s, k).grow(1.0).min_w(0.0));
        panes
    };
    overlays(s, k, narrow, height, layer);

    let mut root = col()
        .key("mail-root")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .focusable(true)
        .on_mount(mounted)
        .on_key(|app: &mut App, event, tx: &mut Tx| actions::on_key(app, event, false, tx))
        .child(header(s, k))
        .child(el().w_full().h(1.0).shrink(0.0).fill(k.c.border_weak))
        .child(body);
    if let Some(bar) = undo_bar(k, m) {
        root = root.child(bar);
    }
    root.child(pump_element(s, cx))
}

fn divider(k: &Kit) -> El {
    el().w(1.0).shrink(0.0).fill(k.c.border_weak)
}

fn header(s: &App, k: &Kit) -> El {
    let m = &s.ui.mail;
    let mut head = row()
        .w_full()
        .items_center()
        .gap(8.0)
        .px(16.0)
        .py(10.0)
        .child(
            text("Mail")
                .font(theme::PAGE_TITLE)
                .color(k.c.text_base)
                .role("heading"),
        )
        .child(el().grow(1.0));
    if m.has_mailbox() {
        head = head
            .child(
                IconButton::new(&icons::KEY)
                    .help("Keyboard shortcuts")
                    .on_press(|s: &mut App| s.ui.mail.sheet = Some(Sheet::Shortcuts))
                    .build(k),
            )
            .child(
                Button::new("Compose")
                    .variant(ButtonVariant::Submit)
                    .help("New message (c)")
                    .on_press(|s: &mut App| compose::start(s, Seed::empty()))
                    .build(k),
            );
    }
    head
}

fn checking(k: &Kit, m: &State) -> El {
    let mut body = col().w_full().grow(1.0).padding(28.0).gap(12.0);
    match &m.status_error {
        Some(err) => {
            body = body.child(widgets::failed(
                k,
                &format!("Could not check the mailbox: {err}"),
                actions::enter,
            ));
        }
        None => {
            body = body
                .child(widgets::muted(k, "Checking mailbox connection\u{2026}"))
                .child(rune_kit::Skeleton::new().size(360.0, 16.0).build(k))
                .child(rune_kit::Skeleton::new().size(280.0, 16.0).build(k));
        }
    }
    body
}

fn welcome(k: &Kit, m: &State) -> El {
    let mut steps = col().gap(6.0).mt(8.0).max_w(460.0);
    for (number, step) in [
        "Open Settings, then Integrations, then Mail.",
        "Enter your SMTP and IMAP details and press Connect.",
        "Come back here. Your inbox loads on its own.",
    ]
    .iter()
    .enumerate()
    {
        steps = steps.child(widgets::muted(k, &format!("{}. {step}", number + 1)));
    }
    let connect = Button::new("Connect mailbox")
        .variant(ButtonVariant::Submit)
        .on_press(|s: &mut App| s.session.open_section(Section::Integrations))
        .build(k);
    let mut body = col().w_full().grow(1.0).items_center().padding(28.0).gap(12.0);
    if let Some(err) = &m.error {
        body = body.child(widgets::failed(k, err, actions::enter));
    }
    body.child(widgets::empty(
        k,
        &icons::CONNECTORS,
        "Connect your mailbox",
        "Read, search, organize, and send emails directly from SeraBot using your own SMTP and IMAP credentials. Your password stays sealed per user on the server.",
        None,
    ))
    .child(steps)
    .child(connect)
}

fn undo_bar(k: &Kit, m: &State) -> Option<El> {
    let entry = m.undo.as_ref()?;
    let mut bar = row()
        .w_full()
        .shrink(0.0)
        .role("status")
        .items_center()
        .gap(8.0)
        .px(16.0)
        .py(8.0)
        .fill(k.c.layer_02)
        .child(
            text(entry.label.clone())
                .font(k.ty.ui)
                .color(k.c.text_base)
                .truncate()
                .grow(1.0)
                .min_w(0.0),
        );
    if let actions::UndoKind::Send { scheduled_id } = &entry.kind {
        let id = scheduled_id.clone();
        bar = bar.child(
            Button::new("Send now")
                .on_press(move |s: &mut App| actions::send_now(s, id.clone()))
                .build(k),
        );
    }
    Some(
        bar.child(
            Button::new("Undo")
                .variant(ButtonVariant::Outline)
                .on_press(actions::run_undo)
                .build(k),
        )
        .child(
            IconButton::new(&icons::X)
                .help("Dismiss")
                .on_press(actions::settle)
                .build(k),
        ),
    )
}

fn overlays(s: &App, k: &Kit, narrow: bool, height: f32, layer: &mut Vec<El>) {
    let m = &s.ui.mail;
    if narrow && m.show_folders {
        Dialog::new("mail-folders-dialog", "Folders and settings")
            .open(true)
            .width(360.0)
            .child(
                widgets::scroll(k, "mail-folders", list::sidebar(k, m))
                    .h(420.0)
                    .grow(0.0),
            )
            .on_close(|s: &mut App| s.ui.mail.show_folders = false)
            .build(k, layer);
    }
    if let Some(uids) = &m.snooze_for {
        snooze_dialog(k, m, uids.clone(), layer);
    }
    match m.sheet {
        Some(Sheet::Shortcuts) => shortcuts_dialog(k, layer),
        Some(Sheet::Signature) => settings::signature_dialog(s, k, layer),
        Some(Sheet::Sender) => settings::sender_dialog(s, k, layer),
        None => {}
    }
    if m.compose.is_some() {
        compose::dialog(s, k, height, layer);
    }
}

fn snooze_dialog(k: &Kit, m: &State, uids: Vec<u32>, layer: &mut Vec<El>) {
    let offset = offset_min();
    let mut body = col().w_full().gap(8.0);
    for (label, at) in actions::snooze_choices(offset) {
        let uids = uids.clone();
        let when = serabot_desktop::mail_view::full_date_label(at, offset);
        body = body.child(
            Button::new(format!("{label}, {when}"))
                .on_press(move |s: &mut App| actions::snooze(s, uids.clone(), at, when.clone()))
                .build(k)
                .w_full(),
        );
    }
    let custom = logic::parse_local_datetime(&m.snooze_custom.text, offset).filter(|at| *at > now());
    let target = uids.clone();
    body = body
        .child(widgets::muted(k, "Or a date and time, like 2026-12-28 09:00"))
        .child(
            row()
                .w_full()
                .gap(8.0)
                .items_center()
                .child(
                    rune_kit::TextInput::new(&m.snooze_custom)
                        .on_edit(|s: &mut App| &mut s.ui.mail.snooze_custom)
                        .label("Snooze date and time")
                        .placeholder("YYYY-MM-DD HH:MM")
                        .build(k)
                        .grow(1.0),
                )
                .child(
                    Button::new("Snooze")
                        .variant(ButtonVariant::Submit)
                        .disabled(custom.is_none())
                        .on_press(move |s: &mut App| {
                            if let Some(at) = custom {
                                let when =
                                    serabot_desktop::mail_view::full_date_label(at, offset);
                                actions::snooze(s, target.clone(), at, when);
                            }
                        })
                        .build(k),
                ),
        );
    Dialog::new("mail-snooze", "Snooze until\u{2026}")
        .open(true)
        .width(420.0)
        .child(body)
        .on_close(|s: &mut App| s.ui.mail.snooze_for = None)
        .build(k, layer);
}

fn shortcuts_dialog(k: &Kit, layer: &mut Vec<El>) {
    let mut table = col().w_full().gap(6.0);
    for (keys, what) in MAIL_SHORTCUTS {
        table = table.child(
            row()
                .w_full()
                .gap(12.0)
                .child(
                    text((*keys).to_owned())
                        .font(k.ty.ui_medium)
                        .color(k.c.text_base)
                        .w(120.0)
                        .shrink(0.0),
                )
                .child(
                    text((*what).to_owned())
                        .font(k.ty.ui)
                        .color(k.c.text_muted)
                        .wrap()
                        .grow(1.0)
                        .min_w(0.0),
                ),
        );
    }
    Dialog::new("mail-shortcuts", "Mail shortcuts")
        .open(true)
        .width(440.0)
        .child(
            widgets::scroll(k, "mail-shortcuts-scroll", table)
                .h(380.0)
                .grow(0.0),
        )
        .on_close(|s: &mut App| s.ui.mail.sheet = None)
        .build(k, layer);
}
