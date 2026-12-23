//! The new message window: recipients as chips, attachments, drafts that save
//! themselves, Undo send and Send later. Nothing leaves before Send.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use rune::{El, FileDialogOptions, Key, KeyEvent, TextEdit, Tx, col, el, row, text};
use rune_kit::{Button, ButtonVariant, Dialog, IconButton, Kit, TextArea, TextInput};
use serabot_desktop::mail_view::{
    MAX_ATTACH_TOTAL_BYTES, add_recipients, check_attachment, compose_deliverability_warnings,
    drain_plausible, format_sender_preview, full_date_label, is_complete_address,
    is_plausible_recipient, recipient_label, sender_email, suggestion_query,
};
use serabot_desktop::{ApiClient, MailContact, MailDraftRequest};

use super::actions::{self, UndoKind, ok, text_err, warn};
use super::jobs::call;
use super::logic::{
    self, Seed, compose_to_body_and_html, format_bytes, format_unix_rfc3339, send_later_presets,
    strip_html_tags,
};
use super::{Sheet, State, now, offset_min, settings};
use crate::app::{App, icons, widgets};

const AUTOSAVE: Duration = Duration::from_secs(3);
const UNDO_CHOICES: [(u32, &str); 3] = [(0, "Off"), (5, "5 seconds"), (10, "10 seconds")];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Field {
    To,
    Cc,
    Bcc,
}

impl Field {
    fn label(self) -> &'static str {
        match self {
            Self::To => "To",
            Self::Cc => "Cc",
            Self::Bcc => "Bcc",
        }
    }
}

#[derive(Default)]
pub struct Recipients {
    pub list: Vec<String>,
    pub input: TextEdit,
}

impl Recipients {
    fn from(raw: &str) -> Self {
        let mut list = Vec::new();
        add_recipients(&mut list, raw);
        Self {
            list,
            input: TextEdit::default(),
        }
    }

    /// Chips plus whatever is still typed in the field.
    pub fn all(&self) -> Vec<String> {
        let mut all = self.list.clone();
        add_recipients(&mut all, &self.input.text);
        all
    }

    fn commit(&mut self) {
        add_recipients(&mut self.list, &self.input.text);
        self.input = TextEdit::default();
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Att {
    pub hash: String,
    pub name: String,
    pub size: u64,
}

pub struct Compose {
    pub id: u64,
    pub title: &'static str,
    pub to: Recipients,
    pub cc: Recipients,
    pub bcc: Recipients,
    pub show_cc: bool,
    pub subject: TextEdit,
    pub body: TextEdit,
    pub html: bool,
    pub preview: bool,
    pub signature_shown: bool,
    pub suggest: Option<(Field, Vec<MailContact>)>,
    pub highlight: usize,
    pub link_open: bool,
    pub link_url: TextEdit,
    pub link_text: TextEdit,
    pub attachments: Vec<Att>,
    pub uploading: usize,
    pub notices: Vec<String>,
    /// Library files to pick from: `None` closed, `Some(None)` loading.
    pub library: Option<Option<Vec<Att>>>,
    pub delay: u32,
    pub later_open: bool,
    pub later_custom: TextEdit,
    pub sending: bool,
    pub error: Option<String>,
    pub draft_note: &'static str,
    draft_uid: Option<u32>,
    saved: String,
    seen: String,
    attempted: String,
    next_save: Instant,
}

impl Compose {
    fn fingerprint(&self) -> String {
        format!(
            "{}\u{1}{}\u{1}{}\u{1}{}",
            self.to.all().join(","),
            self.cc.all().join(","),
            self.subject.text,
            self.body.text
        )
    }

    pub fn save_due(&self) -> bool {
        Instant::now() >= self.next_save
    }

    pub fn save_in_ms(&self) -> i64 {
        self.next_save
            .saturating_duration_since(Instant::now())
            .as_millis() as i64
            + 20
    }

    fn field(&mut self, field: Field) -> &mut Recipients {
        match field {
            Field::To => &mut self.to,
            Field::Cc => &mut self.cc,
            Field::Bcc => &mut self.bcc,
        }
    }

    fn total_bytes(&self) -> u64 {
        self.attachments.iter().map(|a| a.size).sum()
    }

    fn attach(&mut self, att: Att) {
        if !self.attachments.iter().any(|a| a.hash == att.hash) {
            self.attachments.push(att);
        }
    }
}

pub fn start(app: &mut App, seed: Seed) {
    let m = &mut app.ui.mail;
    m.defer_seq += 1;
    let cc = Recipients::from(&seed.cc);
    let mut compose = Compose {
        id: m.defer_seq,
        title: match seed.mode {
            logic::ComposeMode::New => "New message",
            logic::ComposeMode::Reply => "Reply",
            logic::ComposeMode::Forward => "Forward",
        },
        to: Recipients::from(&seed.to),
        show_cc: !cc.list.is_empty(),
        cc,
        bcc: Recipients::default(),
        subject: TextEdit::new(seed.subject),
        body: TextEdit::new(seed.body),
        html: false,
        preview: false,
        signature_shown: false,
        suggest: None,
        highlight: 0,
        link_open: false,
        link_url: TextEdit::default(),
        link_text: TextEdit::default(),
        attachments: Vec::new(),
        uploading: 0,
        notices: Vec::new(),
        library: None,
        delay: 5,
        later_open: false,
        later_custom: TextEdit::default(),
        sending: false,
        error: None,
        draft_note: "",
        draft_uid: None,
        saved: String::new(),
        seen: String::new(),
        attempted: String::new(),
        next_save: Instant::now() + AUTOSAVE,
    };
    // An untouched message is not worth a draft.
    compose.saved = compose.fingerprint();
    compose.seen = compose.saved.clone();
    m.show_folders = false;
    m.sheet = None;
    m.compose = Some(compose);
}

pub fn close(app: &mut App) {
    app.ui.mail.compose = None;
}

fn current(app: &mut App, id: u64) -> Option<&mut Compose> {
    app.ui.mail.compose.as_mut().filter(|c| c.id == id)
}

/// Saves the draft once the text has stopped changing. One try per edit.
pub fn autosave(app: &mut App) {
    let account = app.ui.mail.account.clone();
    let Some(c) = app.ui.mail.compose.as_mut() else {
        return;
    };
    c.next_save = Instant::now() + AUTOSAVE;
    let fp = c.fingerprint();
    let stable = fp == c.seen;
    c.seen = fp.clone();
    let empty = fp.chars().all(|ch| ch == '\u{1}');
    if !stable || empty || c.sending || fp == c.saved || fp == c.attempted {
        return;
    }
    c.attempted = fp.clone();
    c.draft_note = "Saving draft\u{2026}";
    let id = c.id;
    let (body, body_html) = compose_to_body_and_html(&c.body.text, c.html);
    let request = MailDraftRequest {
        account: account.clone(),
        folder: None,
        replace_uid: c.draft_uid,
        to: c.to.all(),
        cc: c.cc.all(),
        subject: c.subject.text.clone(),
        body,
        body_html,
    };
    call(
        app,
        "mail_save_draft",
        move |client| client.mail_save_draft(&request).map_err(text_err),
        move |app, res, _| match res {
            Ok(saved) => {
                if let Some(c) = current(app, id) {
                    c.saved = fp;
                    c.draft_uid = saved.uid;
                    c.draft_note = "Draft saved";
                } else if let Some(uid) = saved.uid {
                    // The message was sent or closed while this was in flight.
                    drop_draft(app, account, saved.folder, uid);
                }
            }
            Err(_) => {
                if let Some(c) = current(app, id) {
                    c.draft_note = "Draft not saved";
                }
            }
        },
    );
}

fn drop_draft(app: &mut App, account: Option<String>, folder: String, uid: u32) {
    call(
        app,
        "mail_delete_draft",
        move |c| {
            c.mail_delete(account.as_deref(), &folder, uid)
                .map_err(text_err)
        },
        |_, _: Result<(), String>, _| {},
    );
}

/// Everything a send needs, checked once.
struct Outgoing {
    to: Vec<String>,
    cc: Vec<String>,
    bcc: Vec<String>,
    subject: String,
    body: String,
    html: Option<String>,
    hashes: Vec<String>,
}

fn outgoing(c: &Compose) -> Result<Outgoing, String> {
    let (to, cc, bcc) = (c.to.all(), c.cc.all(), c.bcc.all());
    let invalid: Vec<&str> = [&to, &cc, &bcc]
        .iter()
        .flat_map(|l| l.iter())
        .filter(|r| !is_plausible_recipient(r))
        .map(String::as_str)
        .collect();
    if !invalid.is_empty() {
        return Err(format!(
            "These are not email addresses: {}",
            invalid.join(", ")
        ));
    }
    if to.is_empty() && cc.is_empty() && bcc.is_empty() {
        return Err("Enter at least one recipient.".to_owned());
    }
    if c.uploading > 0 {
        return Err("Wait for the attachments to finish uploading.".to_owned());
    }
    let (body, html) = compose_to_body_and_html(&c.body.text, c.html);
    Ok(Outgoing {
        to,
        cc,
        bcc,
        subject: c.subject.text.clone(),
        body,
        html,
        hashes: c.attachments.iter().map(|a| a.hash.clone()).collect(),
    })
}

/// Checks the form and marks it sending. `None` when it cannot go.
fn begin(app: &mut App) -> Option<(u64, Option<String>, Outgoing)> {
    let account = app.ui.mail.account.clone();
    let c = app.ui.mail.compose.as_mut()?;
    if c.sending {
        return None;
    }
    c.later_open = false;
    match outgoing(c) {
        Ok(out) => {
            c.sending = true;
            c.error = None;
            Some((c.id, account, out))
        }
        Err(err) => {
            c.error = Some(err);
            None
        }
    }
}

fn failed(app: &mut App, id: u64, err: String) {
    match current(app, id) {
        Some(c) => {
            c.sending = false;
            c.error = Some(err);
        }
        None => warn(app, format!("The message was not sent: {err}")),
    }
}

/// Removes the autosaved draft, closes the window and refreshes Scheduled.
fn finish(app: &mut App, id: u64, account: Option<String>) {
    if let Some(c) = current(app, id) {
        let uid = c.draft_uid;
        close(app);
        if let Some(uid) = uid {
            drop_draft(app, account, "Drafts".to_owned(), uid);
        }
    }
    if app.ui.mail.folder == super::SCHEDULED {
        actions::load_scheduled(app);
    }
}

type Sent = Result<Option<String>, String>;

fn send_now(client: &ApiClient, account: Option<&str>, o: &Outgoing) -> Sent {
    client
        .mail_send(
            account,
            &o.to,
            &o.cc,
            &o.bcc,
            &o.subject,
            &o.body,
            o.html.clone(),
            &o.hashes,
        )
        .map(|()| None)
        .map_err(text_err)
}

pub fn send(app: &mut App) {
    let Some(delay) = app.ui.mail.compose.as_ref().map(|c| c.delay) else {
        return;
    };
    let Some((id, account, out)) = begin(app) else {
        return;
    };
    let acct = account.clone();
    call(
        app,
        "mail_send",
        move |client| {
            let acct = acct.as_deref();
            if delay == 0 {
                return send_now(client, acct, &out);
            }
            match client.mail_send_with_undo(
                acct,
                &out.to,
                &out.cc,
                &out.bcc,
                &out.subject,
                &out.body,
                out.html.clone(),
                now() + i64::from(delay),
                &out.hashes,
            ) {
                Ok(item) => Ok(Some(item.id)),
                // A server without holds sends straight away, as before.
                Err(err) if err.to_string().contains("hold") => send_now(client, acct, &out),
                Err(err) => Err(err.to_string()),
            }
        },
        move |app, res: Sent, _| match res {
            Ok(held) => {
                finish(app, id, account);
                match held {
                    Some(scheduled_id) => {
                        let ttl = Duration::from_secs(u64::from(delay.saturating_sub(1).max(1)));
                        actions::announce(
                            app,
                            "Message sent".to_owned(),
                            UndoKind::Send { scheduled_id },
                            ttl,
                        );
                    }
                    None => ok(app, "Email sent."),
                }
            }
            Err(err) => failed(app, id, err),
        },
    );
}

pub fn send_later(app: &mut App, send_at: i64) {
    if send_at <= now() {
        if let Some(c) = app.ui.mail.compose.as_mut() {
            c.error = Some("Choose a time in the future.".to_owned());
        }
        return;
    }
    let Some((id, account, o)) = begin(app) else {
        return;
    };
    let acct = account.clone();
    call(
        app,
        "mail_schedule",
        move |client| {
            client
                .mail_schedule(
                    acct.as_deref(),
                    &o.to,
                    &o.cc,
                    &o.bcc,
                    &o.subject,
                    &o.body,
                    o.html.clone(),
                    send_at,
                    &o.hashes,
                )
                .map(drop)
                .map_err(text_err)
        },
        move |app, res: Result<(), String>, _| match res {
            Ok(()) => {
                finish(app, id, account);
                ok(
                    app,
                    format!(
                        "Email scheduled for {}.",
                        format_unix_rfc3339(send_at.max(0) as u64)
                    ),
                );
            }
            Err(err) => failed(app, id, err),
        },
    );
}

/// Opens a chat that helps polish the draft. Nothing is sent from there.
fn ai_assist(app: &mut App) {
    let account = app.ui.mail.account.clone();
    let Some(c) = &app.ui.mail.compose else {
        return;
    };
    let prompt = format!(
        "Help me polish this email draft (account: {}) using the mail tools if needed:\nTo: {}\nCc: {}\nSubject: {}\n\n{}",
        account.as_deref().unwrap_or("default"),
        c.to.all().join(", "),
        c.cc.all().join(", "),
        c.subject.text,
        c.body.text
    );
    close(app);
    app.session.replace_composer(prompt);
    app.session
        .open_section(serabot_desktop::session::Section::Chat);
}

// ------------------------------------------------------------ recipients ----

fn typed(app: &mut App, field: Field) {
    let Some(c) = app.ui.mail.compose.as_mut() else {
        return;
    };
    c.error = None;
    let entry = c.field(field);
    let value = entry.input.text.clone();
    if value.contains([',', ';', '\n']) {
        let (accepted, rest) = drain_plausible(&value);
        for a in accepted {
            add_recipients(&mut entry.list, &a);
        }
        entry.input = TextEdit::new(rest);
    } else if value.ends_with(' ') && is_complete_address(value.trim()) {
        entry.commit();
    }
    let query = suggestion_query(&c.field(field).input.text);
    c.suggest = None;
    c.highlight = 0;
    let (Some(query), id) = (query, c.id) else {
        return;
    };
    let wanted = query.clone();
    call(
        app,
        "mail_contacts",
        move |client| client.mail_contacts(&query, 6).map_err(text_err),
        move |app, res: Result<Vec<MailContact>, String>, _| {
            let Some(c) = current(app, id) else { return };
            let entry = c.field(field);
            if suggestion_query(&entry.input.text).as_deref() != Some(wanted.as_str()) {
                return;
            }
            let have: Vec<String> = entry.list.iter().map(|r| sender_email(r)).collect();
            if let Ok(mut found) = res {
                found.retain(|x| !have.contains(&x.email.to_ascii_lowercase()));
                c.suggest = (!found.is_empty()).then_some((field, found));
                c.highlight = 0;
            }
        },
    );
}

pub fn pick(app: &mut App, field: Field, index: usize) {
    let Some(c) = app.ui.mail.compose.as_mut() else {
        return;
    };
    let Some(contact) = c
        .suggest
        .as_ref()
        .filter(|(f, _)| *f == field)
        .and_then(|(_, list)| list.get(index))
    else {
        return;
    };
    let email = contact.email.clone();
    let entry = c.field(field);
    add_recipients(&mut entry.list, &email);
    entry.input = TextEdit::default();
    c.suggest = None;
}

fn field_key(app: &mut App, field: Field, event: &KeyEvent) -> bool {
    let Some(c) = app.ui.mail.compose.as_mut() else {
        return false;
    };
    let count = match &c.suggest {
        Some((f, list)) if *f == field => list.len(),
        _ => 0,
    };
    match event.key {
        Key::Down if count > 0 => c.highlight = (c.highlight + 1) % count,
        Key::Up if count > 0 => c.highlight = (c.highlight + count - 1) % count,
        Key::Enter if count > 0 && !event.mods.ctrl && !event.mods.cmd => {
            let at = c.highlight;
            pick(app, field, at);
        }
        Key::Escape if count > 0 => c.suggest = None,
        _ => return false,
    }
    true
}

fn input_of(s: &mut App, field: Field) -> &mut TextEdit {
    let c = s.ui.mail.compose.as_mut();
    &mut c
        .expect("compose open while its field is edited")
        .field(field)
        .input
}

fn recipient_row(k: &Kit, c: &Compose, field: Field, trailing: Option<El>) -> El {
    let entry = match field {
        Field::To => &c.to,
        Field::Cc => &c.cc,
        Field::Bcc => &c.bcc,
    };
    let lens: fn(&mut App) -> &mut TextEdit = match field {
        Field::To => |s| input_of(s, Field::To),
        Field::Cc => |s| input_of(s, Field::Cc),
        Field::Bcc => |s| input_of(s, Field::Bcc),
    };
    let mut body = col().grow(1.0).min_w(0.0).gap(4.0);
    if !entry.list.is_empty() {
        let mut chips = row().w_full().flex_wrap().gap(4.0);
        for (i, recipient) in entry.list.iter().enumerate() {
            let valid = is_plausible_recipient(recipient);
            let mut chip = row()
                .items_center()
                .gap(4.0)
                .pl(8.0)
                .radius(k.radius.md)
                .fill(if valid { k.c.layer_02 } else { k.c.danger.bg })
                .child(
                    text(recipient_label(recipient))
                        .font(k.ty.ui)
                        .color(if valid { k.c.text_base } else { k.c.danger.fg })
                        .truncate()
                        .max_w(220.0),
                );
            if !valid {
                chip = chip.child(
                    widgets::icon(k, &icons::ALERT, 14.0)
                        .label("This does not look like an email address"),
                );
            }
            chips = chips.child(
                chip.child(
                    IconButton::new(&icons::X)
                        .help(format!("Remove {recipient}"))
                        .side(24.0)
                        .on_press(move |s: &mut App| {
                            if let Some(c) = s.ui.mail.compose.as_mut() {
                                let list = &mut c.field(field).list;
                                if i < list.len() {
                                    list.remove(i);
                                }
                            }
                        })
                        .build(k),
                ),
            );
        }
        body = body.child(chips);
    }
    body = body.child(
        TextInput::new(&entry.input)
            .on_edit(lens)
            .on_change(move |s: &mut App, _: &mut Tx| typed(s, field))
            .on_submit(move |s: &mut App, _: &mut Tx| {
                if let Some(c) = s.ui.mail.compose.as_mut() {
                    c.field(field).commit();
                    c.suggest = None;
                }
            })
            .on_key_preview(move |s: &mut App, event, _| field_key(s, field, event))
            .label(field.label())
            .placeholder("Type an address and press Enter")
            .build(k)
            .w_full(),
    );
    if let Some((f, list)) = &c.suggest
        && *f == field
    {
        let mut menu = col()
            .w_full()
            .radius(k.radius.md)
            .border(1.0, k.c.border_weak)
            .fill(k.c.layer_01)
            .role("listbox");
        for (i, contact) in list.iter().enumerate() {
            let label = if contact.name.is_empty() {
                contact.email.clone()
            } else {
                format!("{}  {}", contact.name, contact.email)
            };
            let option = row()
                .key(format!("mail-suggest-{i}"))
                .w_full()
                .min_h(36.0)
                .items_center()
                .px(8.0)
                .role("option")
                .a11y_selected(i == c.highlight)
                .focusable(true)
                .hover_bg(k.c.hover)
                .on_press(move |s: &mut App| pick(s, field, i))
                .child(
                    text(label)
                        .font(k.ty.ui)
                        .color(k.c.text_base)
                        .truncate()
                        .grow(1.0)
                        .min_w(0.0),
                );
            menu = menu.child(if i == c.highlight {
                option.fill(k.c.hover)
            } else {
                option
            });
        }
        body = body.child(menu);
    }
    let mut line = row()
        .w_full()
        .items_start()
        .gap(8.0)
        .child(field_label(k, field.label()))
        .child(body);
    if let Some(t) = trailing {
        line = line.child(t);
    }
    line
}

fn field_label(k: &Kit, value: &str) -> El {
    text(value.to_owned())
        .font(k.ty.ui)
        .color(k.c.text_muted)
        .w(52.0)
        .shrink(0.0)
        .pt(6.0)
}

// ----------------------------------------------------------- attachments ----

/// Reads the chosen files off the UI thread and uploads them to the Library.
pub fn attach_paths(app: &mut App, paths: Vec<PathBuf>) {
    let Some(c) = app.ui.mail.compose.as_mut() else {
        return;
    };
    if paths.is_empty() {
        return;
    }
    c.notices.clear();
    c.uploading += paths.len();
    let id = c.id;
    let (mut count, mut total) = (c.attachments.len(), c.total_bytes());
    let files = paths.len();
    call(
        app,
        "library_upload",
        move |client| {
            let mut out: Vec<Result<Att, String>> = Vec::new();
            for path in paths {
                let name = path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "file".to_owned());
                let done = (|| {
                    let size = std::fs::metadata(&path)
                        .map_err(|e| format!("{name}: {e}"))?
                        .len();
                    if size > MAX_ATTACH_TOTAL_BYTES {
                        return Err(format!("{name}: too large to attach."));
                    }
                    check_attachment(count, total, size).map_err(|e| format!("{name}: {e}"))?;
                    let bytes = std::fs::read(&path).map_err(|e| format!("{name}: {e}"))?;
                    let reply = client
                        .library_upload(&name, &bytes)
                        .map_err(|e| format!("{name}: {e}"))?;
                    let item = reply
                        .item
                        .ok_or_else(|| format!("{name}: the upload returned no file."))?;
                    Ok(Att {
                        hash: item.id,
                        name: name.clone(),
                        size,
                    })
                })();
                if let Ok(att) = &done {
                    count += 1;
                    total += att.size;
                }
                out.push(done);
            }
            Ok(out)
        },
        move |app, res: Result<Vec<Result<Att, String>>, String>, _| {
            let Some(c) = current(app, id) else { return };
            c.uploading = c.uploading.saturating_sub(files);
            match res {
                Ok(list) => {
                    for item in list {
                        match item {
                            Ok(att) => c.attach(att),
                            Err(note) => c.notices.push(note),
                        }
                    }
                }
                Err(err) => c.notices.push(err),
            }
        },
    );
}

fn choose_files(_: &mut App, tx: &mut Tx) {
    let options = FileDialogOptions {
        title: "Attach files".to_owned(),
        ..FileDialogOptions::default()
    };
    tx.open_files(options, |app: &mut App, choice, _| match choice {
        Ok(Some(paths)) => attach_paths(app, paths),
        Ok(None) => {}
        Err(err) => warn(app, err.to_string()),
    });
}

fn toggle_library(app: &mut App) {
    let Some(c) = app.ui.mail.compose.as_mut() else {
        return;
    };
    if c.library.take().is_some() {
        return;
    }
    c.library = Some(None);
    let id = c.id;
    call(
        app,
        "global_library",
        |client| client.global_library().map_err(text_err),
        move |app, res, _| {
            let Some(c) = current(app, id) else { return };
            if c.library.is_none() {
                return;
            }
            match res {
                Ok(status) => {
                    c.library = Some(Some(
                        status
                            .items
                            .iter()
                            .take(40)
                            .map(|item| Att {
                                hash: item.id.clone(),
                                name: item.label(),
                                size: item.size_bytes.unwrap_or(0),
                            })
                            .collect(),
                    ));
                }
                Err(err) => {
                    c.library = None;
                    c.notices.push(format!("Could not load the Library: {err}"));
                }
            }
        },
    );
}

pub fn toggle_library_item(app: &mut App, att: Att) {
    let Some(c) = app.ui.mail.compose.as_mut() else {
        return;
    };
    if c.attachments.iter().any(|a| a.hash == att.hash) {
        c.attachments.retain(|a| a.hash != att.hash);
        return;
    }
    match check_attachment(c.attachments.len(), c.total_bytes(), att.size.max(1)) {
        Ok(()) => c.attach(att),
        Err(note) => c.notices = vec![format!("{}: {note}", att.name)],
    }
}

fn attachments(k: &Kit, c: &Compose) -> El {
    let mut area = col().w_full().gap(6.0).child(
        row()
            .w_full()
            .items_center()
            .gap(8.0)
            .child(
                Button::new("Attach files")
                    .icon(&icons::PAPERCLIP)
                    .on_press(choose_files)
                    .build(k),
            )
            .child(
                Button::new("From Library")
                    .icon(&icons::LIBRARY)
                    .expanded(c.library.is_some())
                    .on_press(toggle_library)
                    .build(k),
            )
            .child(
                text("or drop files here")
                    .font(k.ty.small)
                    .color(k.c.text_faint)
                    .truncate()
                    .grow(1.0)
                    .min_w(0.0),
            ),
    );
    match &c.library {
        Some(None) => area = area.child(widgets::muted(k, "Loading Library\u{2026}")),
        Some(Some(items)) if items.is_empty() => {
            area = area.child(widgets::muted(k, "No files in your Library yet."));
        }
        Some(Some(items)) => {
            let mut list = col().w_full();
            for item in items {
                let checked = c.attachments.iter().any(|a| a.hash == item.hash);
                let att = item.clone();
                list = list.child(
                    row()
                        .w_full()
                        .min_h(36.0)
                        .items_center()
                        .px(8.0)
                        .child(
                            rune_kit::Checkbox::new(checked)
                                .label(item.name.clone())
                                .on_toggle(move |s: &mut App| toggle_library_item(s, att.clone()))
                                .build(k),
                        ),
                );
            }
            area = area.child(
                widgets::scroll(k, "mail-compose-library", list)
                    .h(148.0)
                    .grow(0.0),
            );
        }
        None => {}
    }
    if !c.attachments.is_empty() || c.uploading > 0 {
        let mut chips = row().w_full().flex_wrap().gap(6.0);
        for att in &c.attachments {
            let hash = att.hash.clone();
            chips = chips.child(
                row()
                    .items_center()
                    .gap(6.0)
                    .pl(8.0)
                    .radius(k.radius.md)
                    .fill(k.c.layer_02)
                    .child(
                        text(att.name.clone())
                            .font(k.ty.ui)
                            .color(k.c.text_base)
                            .truncate()
                            .max_w(240.0),
                    )
                    .child(
                        text(format_bytes(att.size as usize))
                            .font(k.ty.small)
                            .color(k.c.text_muted),
                    )
                    .child(
                        IconButton::new(&icons::X)
                            .help(format!("Remove {}", att.name))
                            .side(24.0)
                            .on_press(move |s: &mut App| {
                                if let Some(c) = s.ui.mail.compose.as_mut() {
                                    c.attachments.retain(|a| a.hash != hash);
                                }
                            })
                            .build(k),
                    ),
            );
        }
        area = area.child(chips);
        let status = if c.uploading > 0 {
            format!("Uploading {}\u{2026}", c.uploading)
        } else {
            format!("{} attached", format_bytes(c.total_bytes() as usize))
        };
        area = area.child(widgets::muted(k, &status));
    }
    for note in &c.notices {
        area = area.child(
            text(note.clone())
                .font(k.ty.ui)
                .color(k.c.danger.fg)
                .wrap()
                .role("alert"),
        );
    }
    area
}

// ----------------------------------------------------------------- body ----

/// Appends a formatting snippet in formatted mode.
fn append(app: &mut App, snippet: &str) {
    if let Some(c) = app.ui.mail.compose.as_mut() {
        let next = format!("{}{snippet}", c.body.text);
        c.body = TextEdit::new(next);
    }
}

fn insert_link(app: &mut App) {
    let Some(c) = app.ui.mail.compose.as_mut() else {
        return;
    };
    let url = c.link_url.text.trim().to_owned();
    if !logic::is_web_link(&url) {
        c.error = Some("A link starts with https:// or http://.".to_owned());
        return;
    }
    let label = c.link_text.text.trim();
    let label = if label.is_empty() { &url } else { label };
    let snippet = format!(
        "<a href=\"{}\">{}</a>",
        logic::escape_html_text(&url),
        logic::escape_html_text(label)
    );
    c.link_open = false;
    c.link_url = TextEdit::default();
    c.link_text = TextEdit::default();
    c.error = None;
    append(app, &snippet);
}

fn with(f: impl Fn(&mut Compose) + 'static) -> impl Fn(&mut App) + 'static {
    move |app: &mut App| {
        if let Some(c) = app.ui.mail.compose.as_mut() {
            f(c);
        }
    }
}

fn format_bar(k: &Kit, c: &Compose) -> El {
    let mut bar = row()
        .w_full()
        .flex_wrap()
        .items_center()
        .gap(4.0)
        .child(
            Button::new("Formatted (HTML)")
                .pressed(c.html)
                .on_press(with(|c| {
                    c.html = !c.html;
                    c.preview = false;
                    c.link_open = false;
                }))
                .build(k),
        );
    if c.html {
        for (label, snippet) in [
            ("Bold", "<b>bold</b>"),
            ("Italic", "<i>italic</i>"),
            ("Underline", "<u>underline</u>"),
            ("Bullets", "\n<ul>\n  <li>Item</li>\n</ul>"),
            ("Quote", "\n<blockquote>Quote</blockquote>"),
        ] {
            bar = bar.child(
                Button::new(label)
                    .variant(ButtonVariant::Ghost)
                    .on_press(move |s: &mut App| append(s, snippet))
                    .build(k),
            );
        }
        bar = bar
            .child(
                Button::new("Link")
                    .variant(ButtonVariant::Ghost)
                    .expanded(c.link_open)
                    .on_press(with(|c| c.link_open = !c.link_open))
                    .build(k),
            )
            .child(
                Button::new("Clear formatting")
                    .variant(ButtonVariant::Ghost)
                    .on_press(with(|c| c.body = TextEdit::new(strip_html_tags(&c.body.text))))
                    .build(k),
            )
            .child(
                Button::new("Preview")
                    .variant(ButtonVariant::Ghost)
                    .pressed(c.preview)
                    .on_press(with(|c| c.preview = !c.preview))
                    .build(k),
            );
    }
    bar
}

fn message(k: &Kit, m: &State, c: &Compose) -> El {
    let mut area = col().w_full().gap(6.0).child(format_bar(k, c));
    if c.link_open {
        area = area.child(
            row()
                .w_full()
                .items_center()
                .gap(8.0)
                .child(
                    TextInput::new(&c.link_url)
                        .on_edit(|s: &mut App| {
                            &mut s.ui.mail.compose.as_mut().expect("compose open").link_url
                        })
                        .label("Link address")
                        .placeholder("https://example.invalid")
                        .build(k)
                        .grow(1.0),
                )
                .child(
                    TextInput::new(&c.link_text)
                        .on_edit(|s: &mut App| {
                            &mut s.ui.mail.compose.as_mut().expect("compose open").link_text
                        })
                        .label("Link text")
                        .placeholder("Link text")
                        .build(k)
                        .grow(1.0),
                )
                .child(Button::new("Insert link").on_press(insert_link).build(k)),
        );
    }
    area = if c.preview && c.html {
        let shown = strip_html_tags(&compose_to_body_and_html(&c.body.text, true).0);
        area.child(
            col()
                .w_full()
                .min_h(150.0)
                .padding(10.0)
                .radius(k.radius.md)
                .border(1.0, k.c.border_weak)
                .child(
                    text(shown)
                        .font(k.ty.body)
                        .color(k.c.text_base)
                        .wrap()
                        .w_full(),
                )
                .child(widgets::muted(k, "Preview shows the text of the message.")),
        )
    } else {
        area.child(
            TextArea::new(&c.body)
                .auto_grow(7, 14)
                .on_edit(|s: &mut App| {
                    &mut s.ui.mail.compose.as_mut().expect("compose open").body
                })
                .label("Message")
                .placeholder("Write your message")
                .build(k)
                .w_full(),
        )
    };
    let signature = m.status.as_ref().and_then(|status| {
        let account = status
            .accounts
            .iter()
            .find(|a| match &m.account {
                Some(label) => &a.account == label,
                None => a.account.is_empty(),
            })?;
        account
            .signature
            .clone()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| account.signature_html.as_deref().map(strip_html_tags))
    });
    if let Some(signature) = signature {
        area = area.child(
            row().child(
                Button::new("Signature preview")
                    .variant(ButtonVariant::Ghost)
                    .expanded(c.signature_shown)
                    .help("Appended automatically on send")
                    .on_press(with(|c| c.signature_shown = !c.signature_shown))
                    .build(k),
            ),
        );
        if c.signature_shown {
            area = area
                .child(widgets::muted(k, "Appended automatically on send"))
                .child(
                    text(signature)
                        .font(k.ty.ui)
                        .color(k.c.text_base)
                        .wrap()
                        .w_full(),
                );
        }
    }
    area
}

fn sender_preview(m: &State) -> (String, bool) {
    let status = m.status.as_ref();
    let account = status.and_then(|s| {
        s.accounts.iter().find(|a| match &m.account {
            Some(label) => &a.account == label,
            None => a.account.is_empty(),
        })
    });
    format_sender_preview(
        account
            .and_then(|a| a.from_name.as_deref())
            .or_else(|| status.and_then(|s| s.from_name.as_deref())),
        account
            .and_then(|a| a.from.as_deref())
            .or_else(|| status.and_then(|s| s.from.as_deref())),
        account
            .and_then(|a| a.username.as_deref())
            .or_else(|| status.and_then(|s| s.username.as_deref())),
    )
}

fn later_menu(k: &Kit, c: &Compose) -> El {
    let offset = offset_min();
    let mut menu = col().w_full().gap(6.0).role("group");
    let mut presets = row().w_full().flex_wrap().gap(6.0);
    for (label, at) in send_later_presets(now(), offset) {
        presets = presets.child(
            Button::new(label)
                .help(full_date_label(at, offset))
                .on_press(move |s: &mut App| send_later(s, at))
                .build(k),
        );
    }
    menu = menu.child(presets);
    let custom = logic::parse_local_datetime(&c.later_custom.text, offset);
    menu.child(
        row()
            .w_full()
            .items_center()
            .gap(8.0)
            .child(
                TextInput::new(&c.later_custom)
                    .on_edit(|s: &mut App| {
                        &mut s.ui.mail.compose.as_mut().expect("compose open").later_custom
                    })
                    .label("Send date and time")
                    .placeholder("YYYY-MM-DD HH:MM")
                    .build(k)
                    .grow(1.0),
            )
            .child(
                Button::new("Schedule")
                    .disabled(custom.is_none())
                    .on_press(move |s: &mut App| {
                        if let Some(at) = custom {
                            send_later(s, at);
                        }
                    })
                    .build(k),
            ),
    )
}

pub fn dialog(s: &App, k: &Kit, window_h: f32, layer: &mut Vec<El>) {
    let m = &s.ui.mail;
    let Some(c) = &m.compose else { return };
    let (preview, has_name) = sender_preview(m);

    let mut from = row()
        .w_full()
        .items_center()
        .gap(8.0)
        .child(field_label(k, "From").pt(0.0))
        .child(
            text(preview)
                .font(k.ty.ui)
                .color(k.c.text_base)
                .truncate()
                .grow(1.0)
                .min_w(0.0),
        );
    if !has_name {
        from = from.child(
            text("No display name")
                .font(k.ty.small)
                .color(k.c.warning.fg),
        );
    }
    from = from.child(
        Button::new(if has_name {
            "Sender settings"
        } else {
            "Set display name"
        })
        .variant(ButtonVariant::Ghost)
        .on_press(|s: &mut App| {
            settings::open_sender(s);
            s.ui.mail.sheet = Some(Sheet::Sender);
        })
        .build(k),
    );

    let toggle_cc = Button::new(if c.show_cc { "Hide Cc/Bcc" } else { "Cc / Bcc" })
        .variant(ButtonVariant::Ghost)
        .on_press(with(|c| c.show_cc = !c.show_cc))
        .build(k);

    let mut form = col()
        .key("mail-compose-form")
        .w_full()
        .gap(10.0)
        .pr(8.0)
        .on_drop_files(|s: &mut App, paths: &[PathBuf], _: &mut Tx| attach_paths(s, paths.to_vec()))
        .child(from)
        .child(recipient_row(k, c, Field::To, Some(toggle_cc)));
    if c.show_cc {
        form = form
            .child(recipient_row(k, c, Field::Cc, None))
            .child(recipient_row(k, c, Field::Bcc, None));
    }
    form = form
        .child(
            row()
                .w_full()
                .items_center()
                .gap(8.0)
                .child(field_label(k, "Subject").pt(0.0))
                .child(
                    TextInput::new(&c.subject)
                        .on_edit(|s: &mut App| {
                            &mut s.ui.mail.compose.as_mut().expect("compose open").subject
                        })
                        .label("Subject")
                        .build(k)
                        .grow(1.0),
                ),
        )
        .child(message(k, m, c))
        .child(attachments(k, c));

    if c.later_open {
        form = form.child(later_menu(k, c));
    }

    let attachment_names: Vec<String> = c.attachments.iter().map(|a| a.name.clone()).collect();
    if !has_name || !c.subject.text.is_empty() || !c.body.text.is_empty() {
        let (plain, html) = compose_to_body_and_html(&c.body.text, c.html);
        for (severity, message) in compose_deliverability_warnings(
            has_name,
            &c.subject.text,
            &plain,
            html.as_deref(),
            &attachment_names,
        ) {
            form = form.child(
                row()
                    .w_full()
                    .gap(8.0)
                    .items_start()
                    .child(
                        text(severity)
                            .font(k.ty.small_medium)
                            .color(k.c.warning.fg)
                            .shrink(0.0),
                    )
                    .child(
                        text(message)
                            .font(k.ty.small)
                            .color(k.c.text_muted)
                            .wrap()
                            .grow(1.0)
                            .min_w(0.0),
                    ),
            );
        }
    }

    let mut undo = row().items_center().gap(4.0).child(
        text("Undo send")
            .font(k.ty.small)
            .color(k.c.text_muted),
    );
    let chosen = UNDO_CHOICES.iter().position(|(v, _)| *v == c.delay);
    undo = undo.child(
        rune_kit::SegmentedControl::new(&["Off", "5s", "10s"], chosen)
            .label("Undo send delay")
            .on_pick(|s: &mut App, i, _| {
                if let Some(c) = s.ui.mail.compose.as_mut() {
                    c.delay = UNDO_CHOICES[i.min(2)].0;
                }
            })
            .build(k),
    );

    let mut footer = col().w_full().gap(8.0);
    if let Some(err) = &c.error {
        footer = footer.child(
            text(err.clone())
                .font(k.ty.ui)
                .color(k.c.danger.fg)
                .wrap()
                .w_full()
                .role("alert"),
        );
    }
    footer = footer.child(
        row()
            .w_full()
            .items_center()
            .flex_wrap()
            .gap(8.0)
            .child(undo)
            .child(
                text(c.draft_note)
                    .font(k.ty.small)
                    .color(k.c.text_faint)
                    .role("status"),
            )
            .child(el().grow(1.0))
            .child(
                Button::new("AI Assist")
                    .icon(&icons::SPARKLES)
                    .variant(ButtonVariant::Ghost)
                    .help("Opens a chat with this draft. Nothing is sent.")
                    .on_press(ai_assist)
                    .build(k),
            )
            .child(Button::new("Cancel").on_press(close).build(k))
            .child(
                Button::new("Send later")
                    .expanded(c.later_open)
                    .disabled(c.sending)
                    .on_press(with(|c| c.later_open = !c.later_open))
                    .build(k),
            )
            .child(
                Button::new(if c.sending { "Sending\u{2026}" } else { "Send" })
                    .variant(ButtonVariant::Submit)
                    .help("Send (Ctrl+Enter)")
                    .disabled(c.sending)
                    .on_press(send)
                    .build(k),
            ),
    );

    let height = (window_h - 270.0).clamp(220.0, 480.0);
    Dialog::new("mail-compose", c.title)
        .open(true)
        .width(680.0)
        .child(
            widgets::scroll(k, "mail-compose-scroll", form)
                .h(height)
                .grow(0.0)
                .on_key_preview(|s: &mut App, event, _| {
                    if event.key == Key::Enter && (event.mods.ctrl || event.mods.cmd) {
                        send(s);
                        return true;
                    }
                    false
                }),
        )
        .footer(footer)
        .on_close(close)
        .build(k, layer);
}
