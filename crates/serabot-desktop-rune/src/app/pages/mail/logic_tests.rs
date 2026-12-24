use std::collections::BTreeSet;

use base64::Engine as _;
use serabot_desktop::MailMessageInfo;

use super::logic::*;

fn sample_msg(uid: u32, flags: &[&str]) -> MailMessageInfo {
    MailMessageInfo {
        uid,
        subject: "Quarterly Report".to_owned(),
        from: "alice@example.test".to_owned(),
        to: "bob@example.test".to_owned(),
        date: "2026-11-24".to_owned(),
        flags: flags.iter().map(|s| (*s).to_owned()).collect(),
        body: "Line one\nLine two".to_owned(),
        body_html: None,
        has_remote_images: false,
        attachments: vec![],
        ..Default::default()
    }
}

#[test]
fn folder_icon_and_label_maps_common_and_custom_folders() {
    assert_eq!(
        folder_icon_and_label("INBOX"),
        ("folder", "Inbox".to_owned())
    );
    assert_eq!(
        folder_icon_and_label("INBOX.Sent"),
        ("send", "Sent".to_owned())
    );
    assert_eq!(
        folder_icon_and_label("Drafts"),
        ("edit", "Drafts".to_owned())
    );
    assert_eq!(
        folder_icon_and_label("Archive"),
        ("library", "Archive".to_owned())
    );
    assert_eq!(
        folder_icon_and_label("Trash"),
        ("trash", "Trash".to_owned())
    );
    assert_eq!(folder_icon_and_label("Junk"), ("alert", "Spam".to_owned()));
    assert_eq!(
        folder_icon_and_label("Clients/Acme"),
        ("folder", "Clients/Acme".to_owned())
    );
}

#[test]
fn unread_and_starred_filters_work() {
    let msgs = vec![
        sample_msg(1, &[]),
        sample_msg(2, &["\\Seen"]),
        sample_msg(3, &["\\Seen", "\\Flagged"]),
        sample_msg(4, &["\\Flagged"]),
    ];
    assert_eq!(filter_messages(&msgs, MailFilter::All).len(), 4);
    assert_eq!(
        filter_messages(&msgs, MailFilter::Unread)
            .into_iter()
            .map(|m| m.uid)
            .collect::<Vec<_>>(),
        vec![1, 4]
    );
    assert_eq!(
        filter_messages(&msgs, MailFilter::Starred)
            .into_iter()
            .map(|m| m.uid)
            .collect::<Vec<_>>(),
        vec![3, 4]
    );
}

#[test]
fn reply_and_forward_formatting_avoids_duplicate_prefixes() {
    assert_eq!(format_reply_subject("Hello"), "Re: Hello");
    assert_eq!(format_reply_subject("Re: Hello"), "Re: Hello");
    assert_eq!(format_reply_subject("re: Hello"), "re: Hello");
    assert_eq!(format_forward_subject("Hello"), "Fwd: Hello");
    assert_eq!(format_forward_subject("Fwd: Hello"), "Fwd: Hello");
    assert_eq!(format_forward_subject("Fw: Hello"), "Fw: Hello");

    let msg = sample_msg(9, &[]);
    let reply = format_reply_quote(&msg);
    assert!(reply.contains("On 2026-11-24, alice@example.test wrote:"));
    assert!(reply.contains("> Line one\n> Line two\n"));

    let fwd = format_forward_quote(&msg);
    assert!(fwd.contains("---------- Forwarded message ----------"));
    assert!(fwd.contains("From: alice@example.test"));
    assert!(fwd.contains("Subject: Quarterly Report"));
}

#[test]
fn ask_bot_prompt_and_recipient_parsing() {
    let msg = sample_msg(42, &[]);
    let prompt = format_ask_bot_prompt(Some("work"), "INBOX", &msg);
    assert!(prompt.contains("account: work, folder: INBOX, UID: 42"));
    assert!(prompt.contains("Subject: Quarterly Report"));

    assert_eq!(
        parse_recipients(" a@b.test , c@d.test; ; e@f.test "),
        vec!["a@b.test", "c@d.test", "e@f.test"]
    );
    assert_eq!(format_bytes(512), "512 B");
    assert_eq!(format_bytes(2048), "2.0 KB");
}

#[test]
fn flags_match_with_or_without_the_backslash() {
    // The server reports `Seen`; older UI code wrote `\\Seen`.
    let mut msg = sample_msg(1, &["Seen", "Flagged"]);
    toggle_flag_local(&mut msg, "\\Seen", false);
    assert!(is_unread(&msg));
    toggle_flag_local(&mut msg, "\\Seen", true);
    assert!(!is_unread(&msg));
    toggle_flag_local(&mut msg, "\\Flagged", false);
    assert!(!is_starred(&msg));
    assert_eq!(msg.flags, vec!["Seen".to_owned()]);
}

#[test]
fn reply_all_keeps_others_and_drops_self_sender_and_duplicates() {
    let mut msg = sample_msg(1, &[]);
    msg.from = "Alice <alice@example.test>".into();
    msg.to = "me@example.test, Bob <bob@example.test>".into();
    msg.cc = "carol@example.test, ME@example.test, alice@example.test".into();
    let draft = Seed::reply_all(&msg, "me@example.test");
    assert_eq!(draft.to, "alice@example.test");
    assert_eq!(draft.cc, "bob@example.test, carol@example.test");
    assert!(draft.subject.starts_with("Re: "));
}

#[test]
fn list_items_group_conversations_and_add_day_headings() {
    let mk = |uid: u32, key: &str, date: &str| MailMessageInfo {
        thread_key: key.into(),
        date: date.into(),
        ..sample_msg(uid, &[])
    };
    let rows = vec![
        mk(5, "t1", "Wed, 25 Nov 2026 09:00:00 +0000"),
        mk(4, "t2", "Wed, 25 Nov 2026 08:00:00 +0000"),
        mk(3, "t1", "Mon, 23 Nov 2026 08:00:00 +0000"),
    ];
    let now = 1_795_600_800; // Wed 25 Nov 2026 10:00 UTC
    let summary = |items: &[ListItem]| -> Vec<String> {
        items
            .iter()
            .map(|item| match item {
                ListItem::Day(label) => format!("day:{label}"),
                ListItem::Row(msg, info) => {
                    format!("{}:{}:{}", msg.uid, info.count, info.is_child)
                }
            })
            .collect()
    };
    let folded = build_list_items(&rows, true, &BTreeSet::new(), now, 0);
    assert_eq!(
        summary(&folded),
        vec!["day:Today", "5:2:false", "4:1:false"]
    );
    let open: BTreeSet<String> = ["t1".to_owned()].into();
    let expanded = build_list_items(&rows, true, &open, now, 0);
    assert_eq!(
        summary(&expanded),
        vec!["day:Today", "5:2:false", "3:1:true", "4:1:false"]
    );
    let flat = build_list_items(&rows, false, &BTreeSet::new(), now, 0);
    assert_eq!(
        summary(&flat),
        vec![
            "day:Today",
            "5:0:false",
            "4:0:false",
            "day:This week",
            "3:0:false"
        ]
    );
}

#[test]
fn strip_html_tags_removes_style_head_and_formats_tables_and_entities() {
    let html = "<html><head><style>.sig{color:#111;}</style></head>\
                <body><style>p{margin:0;}</style>\
                <h2>Jane&#39;s &amp; Co</h2>\
                <table><tr><td>CEO &middot; Acme</td><td>+1&nbsp;555</td></tr>\
                <tr><td>Web: &lt;acme.test&gt; &quot;hi&quot;</td></tr></table></body></html>";
    let plain = strip_html_tags(html);
    assert!(!plain.contains(".sig"));
    assert!(!plain.contains("margin:0"));
    assert_eq!(
        plain,
        "Jane's & Co\nCEO \u{00b7} Acme +1 555\nWeb: <acme.test> \"hi\""
    );
}

#[test]
fn composer_conversion_escapes_addresses_and_keeps_tags() {
    let (plain, html) = compose_to_body_and_html("Hello\nWorld", false);
    assert_eq!(plain, "Hello\nWorld");
    assert!(html.is_none());
    let quote = "From: Alice <alice@example.invalid>\na < b && c > d";
    let (plain, html) = compose_to_body_and_html(quote, true);
    assert_eq!(plain, quote);
    assert!(html.unwrap().contains("&lt;alice@example.invalid&gt;"));
    let (plain, html) = compose_to_body_and_html("<b>Hi</b>\nThere", true);
    assert_eq!(plain, "Hi\nThere");
    assert!(html.unwrap().contains("<b>Hi</b><br>\nThere"));
}

#[test]
fn send_later_and_typed_times_follow_the_member_clock() {
    // Wednesday 2026-11-25 08:00 UTC, clock one hour ahead.
    let now = 1_795_593_600;
    let [hour, tomorrow, monday] = send_later_presets(now, 60);
    assert_eq!(hour.1, now + 3600);
    assert_eq!(tomorrow.1, now + 86_400);
    assert_eq!(monday.1, now + 5 * 86_400);
    assert_eq!(parse_local_datetime("2026-11-25 09:00", 60), Some(now));
    assert_eq!(parse_local_datetime("2026-11-25T09:00", 60), Some(now));
    assert_eq!(parse_local_datetime("tomorrow", 0), None);
}

#[test]
fn signature_builder_and_inline_images() {
    let fields = SignatureFields {
        name: "Alice".into(),
        title: "CEO".into(),
        company: "Example Works".into(),
        phone: "+1 555 0100".into(),
        website: "works.example.invalid".into(),
    };
    let (plain, html) = build_signature_html_and_plain(&fields, Some("data:image/png;base64,AA"));
    assert!(plain.contains("CEO \u{b7} Example Works"));
    assert!(html.contains("https://works.example.invalid"));

    let png = base64::engine::general_purpose::STANDARD.encode(b"\x89PNG123");
    let html = format!("<img src=\"data:image/png;base64,{png}\">");
    let found = extract_data_uri_images(&html);
    assert_eq!(found.len(), 1);
    let rewritten = apply_signature_image_replacements(
        &html,
        &[(
            found[0].val_start,
            found[0].val_end,
            "cid:signature-logo@serabot".to_owned(),
        )],
    );
    assert_eq!(rewritten, "<img src=\"cid:signature-logo@serabot\">");
}

#[test]
fn only_web_links_open_and_html_reads_as_text() {
    assert!(is_web_link("https://news.example.invalid/u"));
    assert!(!is_web_link("javascript:alert(1)"));
    assert!(!is_web_link("file:///etc/passwd"));
    let msg = MailMessageInfo {
        body_html: Some("<p>Hello</p><img src=\"https://t.example.invalid/p\">".into()),
        ..Default::default()
    };
    assert_eq!(readable_body(&msg), "Hello");
}
