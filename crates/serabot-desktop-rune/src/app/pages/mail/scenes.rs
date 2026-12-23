//! Synthetic states for snapshots and tests. Nothing here reaches a server.

use serabot_desktop::session::Section;
use serabot_desktop::{
    MailAccountStatus, MailAttachmentInfo, MailDeliverabilityCheckItem, MailDeliverabilityReport,
    MailMessageInfo, MailSnoozeItem, MailStatus, MailUnsubscribeInfo, SavedMailSearch,
    ScheduledMailItem,
};

use super::logic::Seed;
use super::{SCHEDULED, SNOOZED, Sheet, compose, settings};
use crate::app::{App, Scene, shell};

pub const SCENES: &[Scene] = &[
    ("mail", |app| {
        inbox(app);
    }),
    ("mail-reader", |app| {
        inbox(app);
        open(app);
    }),
    ("mail-selection", |app| {
        inbox(app);
        app.ui.mail.selection.toggle(41);
        app.ui.mail.selection.toggle(39);
    }),
    ("mail-empty", |app| {
        shell::signed_in(app, Section::Mail);
        app.ui.mail.status = Some(MailStatus::default());
    }),
    ("mail-checking", |app| shell::signed_in(app, Section::Mail)),
    ("mail-loading", |app| {
        inbox(app);
        app.ui.mail.messages.clear();
        app.ui.mail.loading_list = true;
        app.ui.mail.loading_reader = true;
    }),
    ("mail-failed", |app| {
        inbox(app);
        app.ui.mail.messages.clear();
        app.ui.mail.error = Some("The mail server did not answer. Check your connection.".into());
    }),
    ("mail-compose", |app| {
        inbox(app);
        open(app);
        let msg = app.ui.mail.selected.clone().expect("open message");
        compose::start(app, Seed::reply_to(&msg));
    }),
    ("mail-snooze", |app| {
        inbox(app);
        app.ui.mail.snooze_for = Some(vec![41]);
    }),
    ("mail-shortcuts", |app| {
        inbox(app);
        app.ui.mail.sheet = Some(Sheet::Shortcuts);
    }),
    ("mail-signature", |app| {
        inbox(app);
        settings::open_signature(app);
    }),
    ("mail-sender", |app| {
        inbox(app);
        settings::open_sender(app);
        app.ui.mail.sender.checking = false;
        app.ui.mail.sender.report = Some(report());
    }),
    ("mail-scheduled", |app| {
        inbox(app);
        app.ui.mail.folder = SCHEDULED.to_owned();
        app.ui.mail.scheduled = vec![ScheduledMailItem {
            id: "s1".into(),
            to: vec!["rana@example.invalid".into()],
            subject: "Minutes from the planning call".into(),
            body: "Here are the notes.\nTalk soon.".into(),
            send_at: 1_798_448_400,
            status: "pending".into(),
            ..Default::default()
        }];
        app.ui.mail.scheduled_open = Some("s1".into());
    }),
    ("mail-snoozed", |app| {
        inbox(app);
        app.ui.mail.folder = SNOOZED.to_owned();
        app.ui.mail.snoozed = vec![MailSnoozeItem {
            id: "z1".into(),
            folder: "INBOX".into(),
            uid: 30,
            subject: "Renewal quote".into(),
            from_addr: "Theo Lang <theo@example.invalid>".into(),
            wake_at: 1_798_448_400,
            ..Default::default()
        }];
    }),
    ("mail-folders", |app| {
        inbox(app);
        app.ui.mail.show_folders = true;
    }),
];

fn message(uid: u32, from: &str, subject: &str, date: &str, flags: &[&str]) -> MailMessageInfo {
    MailMessageInfo {
        uid,
        from: from.into(),
        to: "me@example.invalid".into(),
        subject: subject.into(),
        date: date.into(),
        flags: flags.iter().map(|f| (*f).to_owned()).collect(),
        snippet: "Could you look at the numbers before we meet on Thursday".into(),
        thread_key: subject.trim_start_matches("Re: ").to_owned(),
        ..Default::default()
    }
}

pub fn inbox(app: &mut App) {
    shell::signed_in(app, Section::Mail);
    let m = &mut app.ui.mail;
    m.status = Some(MailStatus {
        connected: true,
        username: Some("me@example.invalid".into()),
        from_name: Some("Sam Rivers".into()),
        accounts: vec![
            MailAccountStatus {
                account: String::new(),
                username: Some("me@example.invalid".into()),
                from_name: Some("Sam Rivers".into()),
                signature: Some("Sam Rivers\nExample Works".into()),
                ..Default::default()
            },
            MailAccountStatus {
                account: "work".into(),
                ..Default::default()
            },
        ],
        ..Default::default()
    });
    m.folders = ["INBOX", "Sent", "Drafts", "Archive", "Trash", "Junk"]
        .map(str::to_owned)
        .to_vec();
    let mut first = message(
        41,
        "Rana Haddad <rana@example.invalid>",
        "Quarterly figures, final check before the board meets",
        "Wed, 23 Dec 2026 09:12:00 +0000",
        &[],
    );
    first.has_attachments = true;
    m.messages = vec![
        first,
        message(
            40,
            "Theo Lang <theo@example.invalid>",
            "Re: Venue for January",
            "Wed, 23 Dec 2026 08:02:00 +0000",
            &["Seen", "Flagged"],
        ),
        message(
            39,
            "news@letters.example.invalid",
            "This week in planning",
            "Mon, 21 Dec 2026 17:40:00 +0000",
            &["Seen"],
        ),
        message(
            33,
            "Theo Lang <theo@example.invalid>",
            "Venue for January",
            "Fri, 11 Dec 2026 10:00:00 +0000",
            &["Seen"],
        ),
    ];
    m.saved = vec![SavedMailSearch {
        id: "q1".into(),
        name: "Unread from Rana".into(),
        query: "from:rana is:unread".into(),
        ..Default::default()
    }];
}

pub fn open(app: &mut App) {
    let mut msg = app.ui.mail.messages[0].clone();
    msg.flags = vec!["Seen".into()];
    msg.cc = "theo@example.invalid".into();
    msg.body = "Hi Sam,\n\nThe figures are ready. Could you look at the numbers before we meet on Thursday? The open question is the travel line, which is higher than planned.\n\nThanks,\nRana".into();
    msg.has_remote_images = true;
    msg.attachments = vec![MailAttachmentInfo {
        name: "figures-q4.xlsx".into(),
        content_type: "application/vnd.ms-excel".into(),
        size: 48_300,
        ..Default::default()
    }];
    msg.unsubscribe = Some(MailUnsubscribeInfo {
        mailto: Some("mailto:leave@letters.example.invalid".into()),
        ..Default::default()
    });
    app.ui.mail.selected = Some(msg);
}

fn report() -> MailDeliverabilityReport {
    let check = |label: &str, status: &str, detail: &str, fix: Option<&str>| {
        MailDeliverabilityCheckItem {
            label: label.into(),
            status: status.into(),
            detail: detail.into(),
            fix: fix.map(str::to_owned),
            ..Default::default()
        }
    };
    MailDeliverabilityReport {
        domain: "example.invalid".into(),
        score: 72,
        grade: "fair".into(),
        checks: vec![
            check("SPF", "pass", "A record allows this server to send.", None),
            check(
                "DMARC",
                "warn",
                "No DMARC policy was found for the domain.",
                Some("Publish a DMARC record at _dmarc.example.invalid."),
            ),
        ],
        ..Default::default()
    }
}
