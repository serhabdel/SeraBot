//! Mail accounts (SMTP and IMAP): list, test, deliverability and the form.

use std::collections::BTreeMap;

use rune::{El, TextEdit, Tx, col, row, text};
use rune_kit::{ButtonVariant, Kit, Select, SelectOption, SelectState, TextArea};
use serabot_desktop::mail_view::format_sender_preview;
use serabot_desktop::session::Section;
use serabot_desktop::theme::Tone;
use serabot_desktop::{
    MailConnectRequest, MailConnectResponse, MailDeliverabilityReport, MailProbeOutcome,
    MailSecurity, MailStatus, validate_mail_connect_with_mode,
};

use super::parts::{self, chip, note, styled};
use super::{Confirm, inbox, remote};
use crate::app::{App, widgets};

/// What the last Test or Deliverability press answered for one mailbox.
pub enum Answer {
    Test(MailConnectResponse),
    Deliverability(MailDeliverabilityReport),
}

#[derive(Default)]
pub struct Mail {
    pub status: Option<Result<MailStatus, String>>,
    pub form: Option<Form>,
    pub answers: BTreeMap<String, Answer>,
    pub busy: bool,
    pub error: Option<String>,
}

pub struct Form {
    pub editing: bool,
    pub account: TextEdit,
    pub smtp_host: TextEdit,
    pub smtp_port: TextEdit,
    pub smtp_security: MailSecurity,
    pub imap_host: TextEdit,
    pub imap_port: TextEdit,
    pub imap_security: MailSecurity,
    pub username: TextEdit,
    pub password: TextEdit,
    pub from_name: TextEdit,
    pub from: TextEdit,
    pub reply_to: TextEdit,
    pub signature: TextEdit,
    pub smtp_open: SelectState,
    pub imap_open: SelectState,
}

impl Default for Form {
    fn default() -> Self {
        let empty = || TextEdit::new("");
        Self {
            editing: false,
            account: empty(),
            smtp_host: empty(),
            smtp_port: TextEdit::new("587"),
            smtp_security: MailSecurity::StartTls,
            imap_host: empty(),
            imap_port: TextEdit::new("993"),
            imap_security: MailSecurity::Ssl,
            username: empty(),
            password: empty(),
            from_name: empty(),
            from: empty(),
            reply_to: empty(),
            signature: empty(),
            smtp_open: SelectState::default(),
            imap_open: SelectState::default(),
        }
    }
}

fn form(app: &mut App) -> &mut Form {
    app.ui.integrations.mail.form.get_or_insert_default()
}

fn label_of(account: &str) -> String {
    if account.is_empty() {
        "default".to_owned()
    } else {
        account.to_owned()
    }
}

pub fn load(app: &mut App, tx: &mut Tx) {
    remote::run(
        app,
        tx,
        inbox,
        |c| remote::client(&c)?.mail_status().map_err(|e| e.to_string()),
        |a, _, result| a.ui.integrations.mail.status = Some(result),
    );
}

pub fn view(s: &App, k: &Kit, over: &mut Vec<El>) -> (Vec<El>, Option<El>) {
    let mail = &s.ui.integrations.mail;
    let mut head = col().w_full().child(note(
        k,
        "Personal mailboxes for reading and sending email (writes ask you first).",
    ));
    if mail.status.is_none() && s.session.credentials.is_some() {
        head = head.on_mount(load);
    }
    let mut out = vec![head];
    let status = match &mail.status {
        None => {
            out.push(note(k, "Checking…"));
            None
        }
        Some(Err(error)) => {
            out.push(parts::error(k, error));
            out.push(parts::actions(vec![parts::button(
                k,
                "mail-retry",
                "Try again",
                load,
            )]));
            None
        }
        Some(Ok(status)) => Some(status),
    };
    let accounts = status.map(|s| s.accounts.as_slice()).unwrap_or_default();
    let connected = status.is_some_and(|s| s.connected || !s.accounts.is_empty());
    if let Some(error) = &mail.error {
        out.push(parts::error(k, error));
    }
    for account in accounts {
        let name = account.account.clone();
        let shown = label_of(&name);
        let (sender, has_name) = format_sender_preview(
            account.from_name.as_deref(),
            account.from.as_deref(),
            account.username.as_deref(),
        );
        let mut entry = col()
            .key(format!("mailbox-{shown}"))
            .w_full()
            .gap(4.0)
            .child(
                row()
                    .w_full()
                    .gap(8.0)
                    .items_center()
                    .child(
                        text(shown.clone())
                            .font(k.ty.body_medium)
                            .color(k.c.text_base)
                            .grow(1.0)
                            .min_w(0.0)
                            .truncate(),
                    )
                    .child(if has_name {
                        chip(k, Tone::Ok, "Connected")
                    } else {
                        chip(k, Tone::Warn, "No display name")
                    }),
            )
            .child(note(k, &sender))
            .child(note(
                k,
                &format!(
                    "SMTP {} · IMAP {}",
                    account.smtp_host.clone().unwrap_or_default(),
                    account.imap_host.clone().unwrap_or_default()
                ),
            ));
        let edit = account.clone();
        let (deliver, test, remove) = (name.clone(), name.clone(), name.clone());
        entry = entry.child(parts::actions(vec![
            parts::button(k, &format!("mail-edit-{shown}"), "Edit", move |a, _| {
                let value = |v: &Option<String>| TextEdit::new(v.clone().unwrap_or_default());
                a.ui.integrations.mail.form = Some(Form {
                    editing: true,
                    account: TextEdit::new(edit.account.as_str()),
                    smtp_host: value(&edit.smtp_host),
                    smtp_port: TextEdit::new(edit.smtp_port.unwrap_or(587).to_string()),
                    smtp_security: edit.smtp_security.unwrap_or(MailSecurity::StartTls),
                    imap_host: value(&edit.imap_host),
                    imap_port: TextEdit::new(edit.imap_port.unwrap_or(993).to_string()),
                    imap_security: edit.imap_security.unwrap_or(MailSecurity::Ssl),
                    username: value(&edit.username),
                    from_name: value(&edit.from_name),
                    from: value(&edit.from),
                    reply_to: value(&edit.reply_to),
                    signature: value(&edit.signature),
                    ..Form::default()
                });
            }),
            parts::ghost(
                k,
                &format!("mail-deliver-{shown}"),
                "Deliverability",
                move |a, tx| deliverability(a, tx, deliver.clone()),
            ),
            parts::ghost(k, &format!("mail-test-{shown}"), "Test", move |a, tx| {
                test_mail(a, tx, test.clone());
            }),
            parts::ghost(
                k,
                &format!("mail-disconnect-{shown}"),
                "Disconnect",
                move |a, _| {
                    a.ui.integrations.confirm = Some(Confirm::Mail(remove.clone()));
                },
            ),
        ]));
        match mail.answers.get(&name) {
            Some(Answer::Test(reply)) => {
                for (what, outcome) in [("SMTP", &reply.smtp_test), ("IMAP", &reply.imap_test)] {
                    entry = entry.child(match outcome {
                        MailProbeOutcome::Ok => note(k, &format!("{what}: Login OK")),
                        MailProbeOutcome::Error(e) => parts::error(k, &format!("{what}: {e}")),
                    });
                }
            }
            Some(Answer::Deliverability(report)) => {
                entry = entry
                    .child(parts::body(
                        k,
                        &format!("Score {} ({})", report.score, report.grade),
                    ))
                    .child(note(k, &report.formatted_from));
                for check in &report.checks {
                    entry = entry.child(note(
                        k,
                        &format!("{} · {}: {}", check.label, check.status, check.detail),
                    ));
                    if let Some(fix) = &check.fix {
                        entry = entry.child(note(k, &format!("Fix: {fix}")));
                    }
                }
            }
            None => {}
        }
        out.push(entry);
    }
    if connected {
        let mut buttons = vec![parts::button(k, "mail-open", "Open Mail", |a, _| {
            super::sheet::close(a);
            a.session.open_page(Section::Mail);
        })];
        if mail.form.is_none() {
            buttons.push(parts::ghost(
                k,
                "mail-add",
                "Add another mailbox",
                |a, _| a.ui.integrations.mail.form = Some(Form::default()),
            ));
        }
        out.push(parts::actions(buttons));
    }
    let mut footer = None;
    match &mail.form {
        Some(f) => {
            // The actions ride in the dialog footer so they stay reachable
            // while the form fields scroll.
            let (mut fields, actions) = fields(s, k, f, connected, over);
            out.append(&mut fields);
            footer = Some(actions);
        }
        None if !connected && status.is_some() => {
            // Nothing is connected yet: the form is the first thing to do.
            out.push(parts::actions(vec![parts::primary(
                k,
                "mail-setup",
                "Set up a mailbox",
                |a, _| a.ui.integrations.mail.form = Some(Form::default()),
            )]));
        }
        None => {}
    }
    (out, footer)
}

fn security_select(
    k: &Kit,
    key: &str,
    current: MailSecurity,
    open: &SelectState,
    access: fn(&mut App) -> &mut SelectState,
    pick: fn(&mut App, MailSecurity),
    over: &mut Vec<El>,
) -> El {
    let options = MailSecurity::ALL
        .iter()
        .map(|m| SelectOption::new(m.as_str(), m.label()));
    Select::options(key, options)
        .label("Security")
        .current(Some(current.as_str()))
        .fill()
        .open_state(open, access)
        .on_choose(move |a: &mut App, id: &str, _| pick(a, MailSecurity::parse(id)))
        .build(k, over)
}

fn fields(s: &App, k: &Kit, f: &Form, connected: bool, over: &mut Vec<El>) -> (Vec<El>, El) {
    let st = &s.ui.integrations;
    let busy = st.mail.busy;
    let mut out = vec![widgets::section_title(
        k,
        if f.editing {
            "Edit mailbox"
        } else {
            "Connect a mailbox"
        },
    )];
    if f.editing {
        out.push(note(k, &format!("Account: {}", label_of(&f.account.text))));
    } else {
        out.push(parts::input(
            k,
            "mail-account",
            "Account label (empty for the default mailbox)",
            &f.account,
            "work",
            |a| &mut form(a).account,
        ));
    }
    out.push(parts::actions(vec![parts::ghost(
        k,
        "mail-hostinger",
        "Use Hostinger settings",
        |a, _| {
            let f = form(a);
            f.smtp_host = TextEdit::new("smtp.hostinger.com");
            f.smtp_port = TextEdit::new("587");
            f.smtp_security = MailSecurity::StartTls;
            f.imap_host = TextEdit::new("imap.hostinger.com");
            f.imap_port = TextEdit::new("993");
            f.imap_security = MailSecurity::Ssl;
            a.ui.integrations.mail.error = None;
        },
    )]));
    out.push(parts::input(
        k,
        "mail-smtp-host",
        "SMTP host",
        &f.smtp_host,
        "smtp.example.invalid",
        |a| &mut form(a).smtp_host,
    ));
    out.push(parts::input(
        k,
        "mail-smtp-port",
        "SMTP port",
        &f.smtp_port,
        "587",
        |a| &mut form(a).smtp_port,
    ));
    let smtp = security_select(
        k,
        "mail-smtp-security",
        f.smtp_security,
        &f.smtp_open,
        |a| &mut form(a).smtp_open,
        |a, v| form(a).smtp_security = v,
        over,
    );
    out.push(parts::labelled(k, "SMTP security", smtp));
    out.push(parts::input(
        k,
        "mail-imap-host",
        "IMAP host",
        &f.imap_host,
        "imap.example.invalid",
        |a| &mut form(a).imap_host,
    ));
    out.push(parts::input(
        k,
        "mail-imap-port",
        "IMAP port",
        &f.imap_port,
        "993",
        |a| &mut form(a).imap_port,
    ));
    let imap = security_select(
        k,
        "mail-imap-security",
        f.imap_security,
        &f.imap_open,
        |a| &mut form(a).imap_open,
        |a, v| form(a).imap_security = v,
        over,
    );
    out.push(parts::labelled(k, "IMAP security", imap));
    out.push(parts::input(
        k,
        "mail-username",
        "Username",
        &f.username,
        "you@example.invalid",
        |a| &mut form(a).username,
    ));
    out.push(parts::secret(
        k,
        "mail-password",
        "Password",
        &f.password,
        if f.editing {
            "Leave blank to keep it"
        } else {
            "Password"
        },
        st.revealed.contains("mail-password"),
        |a| &mut form(a).password,
        |a| a.ui.integrations.toggle("mail-password"),
        submit,
    ));
    out.push(parts::input(
        k,
        "mail-from-name",
        "Sender display name",
        &f.from_name,
        "",
        |a| &mut form(a).from_name,
    ));
    out.push(parts::input(
        k,
        "mail-from",
        "From address",
        &f.from,
        "",
        |a| &mut form(a).from,
    ));
    out.push(parts::input(
        k,
        "mail-reply-to",
        "Reply-To",
        &f.reply_to,
        "",
        |a| &mut form(a).reply_to,
    ));
    let signature = TextArea::new(&f.signature)
        .label("Signature")
        .width(None)
        .auto_grow(2, 6)
        .on_edit(|a: &mut App| &mut form(a).signature)
        .build(k);
    out.push(parts::labelled(k, "Signature", signature));
    out.push(note(
        k,
        if f.editing {
            "Leave the password blank to keep your saved password. Saving tests both SMTP and IMAP login."
        } else {
            "Credentials are sealed per user on the server and never sent back to this app. Connecting tests both SMTP and IMAP login."
        },
    ));
    let label = if busy {
        "Testing and saving…"
    } else if f.editing {
        "Save changes"
    } else {
        "Connect and test"
    };
    let mut buttons = vec![styled(
        k,
        "mail-submit",
        label,
        ButtonVariant::Submit,
        busy,
        submit,
    )];
    if connected || f.editing {
        buttons.push(parts::ghost(k, "mail-cancel", "Cancel", |a, _| {
            a.ui.integrations.mail.form = None;
            a.ui.integrations.mail.error = None;
        }));
    }
    (out, parts::actions(buttons))
}

/// The request for the form as typed, or what is wrong with it.
pub fn request(f: &Form, status: Option<&MailStatus>) -> Result<MailConnectRequest, String> {
    let port = |edit: &TextEdit, which: &str| {
        edit.text
            .trim()
            .parse::<u16>()
            .map_err(|_| format!("Enter a valid {which} port (1 to 65535)."))
    };
    let smtp_port = port(&f.smtp_port, "SMTP")?;
    let imap_port = port(&f.imap_port, "IMAP")?;
    let account = f.account.text.trim().to_owned();
    if !f.editing
        && status.is_some_and(|s| {
            s.accounts
                .iter()
                .any(|a| a.account.eq_ignore_ascii_case(&account))
        })
    {
        return Err(format!(
            "Mailbox \"{}\" is already connected. Click Edit on it to update settings, or choose a different label.",
            label_of(&account)
        ));
    }
    // When editing, an empty value clears the saved one.
    let optional = |edit: &TextEdit| {
        let value = edit.text.trim().to_owned();
        (f.editing || !value.is_empty()).then_some(value)
    };
    let req = MailConnectRequest {
        account: (!account.is_empty()).then_some(account),
        signature: optional(&f.signature),
        smtp_host: f.smtp_host.text.trim().to_owned(),
        smtp_port,
        smtp_security: f.smtp_security,
        username: f.username.text.trim().to_owned(),
        password: f.password.text.clone(),
        imap_host: f.imap_host.text.trim().to_owned(),
        imap_port,
        imap_security: f.imap_security,
        from: optional(&f.from),
        from_name: optional(&f.from_name),
        reply_to: optional(&f.reply_to),
    };
    validate_mail_connect_with_mode(&req, f.editing).map_err(|e| e.to_string())?;
    Ok(req)
}

pub fn submit(app: &mut App, tx: &mut Tx) {
    let mail = &mut app.ui.integrations.mail;
    let Some(f) = mail.form.as_ref() else {
        return;
    };
    if mail.busy {
        return;
    }
    mail.error = None;
    let status = mail.status.as_ref().and_then(|s| s.as_ref().ok());
    let request = match request(f, status) {
        Ok(request) => request,
        Err(error) => {
            mail.error = Some(error);
            return;
        }
    };
    let is_update = f.editing;
    mail.busy = true;
    remote::run(
        app,
        tx,
        inbox,
        move |c| {
            let client = remote::client(&c)?;
            let reply = client
                .mail_connect_with_mode(&request, is_update)
                .map_err(|e| e.to_string());
            // `request`'s Drop wipes the password when the closure lets it go.
            Ok((reply?, client.mail_status().map_err(|e| e.to_string())))
        },
        |a, _, result| {
            let mail = &mut a.ui.integrations.mail;
            mail.busy = false;
            match result {
                Ok((reply, status)) => {
                    let both = reply.smtp_test == MailProbeOutcome::Ok
                        && reply.imap_test == MailProbeOutcome::Ok;
                    let account = reply.account.clone().unwrap_or_default();
                    mail.answers.insert(account, Answer::Test(reply));
                    if both {
                        mail.form = None;
                    } else {
                        mail.error = Some("Saved, but a login test failed.".to_owned());
                        if let Some(f) = mail.form.as_mut() {
                            parts::wipe(&mut f.password);
                        }
                    }
                    mail.status = Some(status);
                }
                Err(error) => mail.error = Some(error),
            }
        },
    );
}

fn test_mail(app: &mut App, tx: &mut Tx, account: String) {
    app.ui.integrations.mail.error = None;
    app.ui.integrations.mail.answers.remove(&account);
    let name = account.clone();
    remote::run(
        app,
        tx,
        inbox,
        move |c| {
            remote::client(&c)?
                .mail_test((!account.is_empty()).then_some(account.as_str()))
                .map_err(|e| e.to_string())
        },
        move |a, _, result| match result {
            Ok(reply) => {
                a.ui.integrations
                    .mail
                    .answers
                    .insert(name, Answer::Test(reply));
            }
            Err(error) => a.ui.integrations.mail.error = Some(error),
        },
    );
}

fn deliverability(app: &mut App, tx: &mut Tx, account: String) {
    app.ui.integrations.mail.error = None;
    app.ui.integrations.mail.answers.remove(&account);
    let name = account.clone();
    remote::run(
        app,
        tx,
        inbox,
        move |c| {
            remote::client(&c)?
                .mail_deliverability((!account.is_empty()).then_some(account.as_str()))
                .map_err(|e| e.to_string())
        },
        move |a, _, result| match result {
            Ok(report) => {
                a.ui.integrations
                    .mail
                    .answers
                    .insert(name, Answer::Deliverability(report));
            }
            Err(error) => a.ui.integrations.mail.error = Some(error),
        },
    );
}

pub fn disconnect(app: &mut App, tx: &mut Tx, account: String) {
    remote::run(
        app,
        tx,
        inbox,
        move |c| {
            let client = remote::client(&c)?;
            client
                .mail_disconnect((!account.is_empty()).then_some(account.as_str()))
                .map_err(|e| e.to_string())?;
            client.mail_status().map_err(|e| e.to_string())
        },
        |a, _, result| {
            let mail = &mut a.ui.integrations.mail;
            match result {
                Ok(status) => {
                    mail.answers.clear();
                    mail.form = None;
                    mail.status = Some(Ok(status));
                }
                Err(error) => mail.error = Some(error),
            }
        },
    );
}
