//! Pure rules ported from the Dioxus mail window (`ui_mail.rs`): reply and
//! forward quoting, HTML to safe text, the signature builder, send-later times
//! and the conversation list. No UI and no network.
//!
//! Mail headers and bodies are untrusted: they are only ever shown as text.

use std::collections::BTreeSet;

use base64::Engine as _;
use serabot_desktop::bot_library::LibraryItem;
use serabot_desktop::mail_view::{
    DayBucket, day_bucket, group_threads, local_time_at, parse_mail_date,
};
use serabot_desktop::{MailMessageInfo, MailStatus};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MailFilter {
    #[default]
    All,
    Unread,
    Starred,
}

/// Where a row sits inside a conversation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ThreadInfo {
    pub count: usize,
    pub expanded: bool,
    pub is_child: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ComposeMode {
    New,
    Reply,
    Forward,
}

/// What a new message window starts with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Seed {
    pub mode: ComposeMode,
    pub to: String,
    pub cc: String,
    pub subject: String,
    pub body: String,
}

impl Seed {
    pub fn empty() -> Self {
        Self {
            mode: ComposeMode::New,
            to: String::new(),
            cc: String::new(),
            subject: String::new(),
            body: String::new(),
        }
    }

    pub fn reply_to(msg: &MailMessageInfo) -> Self {
        Self {
            mode: ComposeMode::Reply,
            to: extract_email_addr(&msg.from),
            cc: String::new(),
            subject: format_reply_subject(&msg.subject),
            body: format_reply_quote(msg),
        }
    }

    /// Reply to the sender and keep everyone else on Cc, leaving out the sender,
    /// the mailbox's own address and duplicates.
    pub fn reply_all(msg: &MailMessageInfo, own: &str) -> Self {
        let mut base = Self::reply_to(msg);
        let own = own.trim().to_ascii_lowercase();
        let sender = extract_email_addr(&msg.from).to_ascii_lowercase();
        let mut cc: Vec<String> = Vec::new();
        for raw in [&msg.to, &msg.cc] {
            for entry in parse_recipients(raw) {
                let addr = extract_email_addr(&entry);
                let lower = addr.to_ascii_lowercase();
                if lower.is_empty() || lower == own || lower == sender {
                    continue;
                }
                if !cc.iter().any(|c| c.eq_ignore_ascii_case(&addr)) {
                    cc.push(addr);
                }
            }
        }
        base.cc = cc.join(", ");
        base
    }

    pub fn forward_of(msg: &MailMessageInfo) -> Self {
        Self {
            mode: ComposeMode::Forward,
            to: String::new(),
            cc: String::new(),
            subject: format_forward_subject(&msg.subject),
            body: format_forward_quote(msg),
        }
    }
}

pub fn extract_email_addr(raw: &str) -> String {
    let trimmed = raw.trim();
    if let (Some(start), Some(end)) = (trimmed.rfind('<'), trimmed.rfind('>'))
        && start < end
    {
        return trimmed[start + 1..end].trim().to_owned();
    }
    trimmed.to_owned()
}

pub fn escape_html_text(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            _ => out.push(ch),
        }
    }
    out
}

/// Remove `<tag ...>...</tag>` blocks (case-insensitive) so CSS/metadata never leaks into plain text.
fn strip_tag_block(input: &str, tag_name: &str) -> String {
    let lower = input.to_ascii_lowercase();
    let open_pat = format!("<{tag_name}");
    let close_pat = format!("</{tag_name}>");
    let mut out = String::with_capacity(input.len());
    let mut pos = 0;
    while pos < input.len() {
        let Some(rel_start) = lower[pos..].find(&open_pat) else {
            out.push_str(&input[pos..]);
            break;
        };
        let start = pos + rel_start;
        let after = start + open_pat.len();
        let is_exact_tag = lower[after..]
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_whitespace() || c == '>' || c == '/');
        if !is_exact_tag {
            out.push_str(&input[pos..after]);
            pos = after;
            continue;
        }
        out.push_str(&input[pos..start]);
        if let Some(rel_end) = lower[after..].find(&close_pat) {
            pos = after + rel_end + close_pat.len();
        } else {
            break;
        }
    }
    out
}

/// Strip HTML tags (and `<style>`/`<head>`/`<script>` blocks) to produce a clean plain-text fallback.
pub fn strip_html_tags(html: &str) -> String {
    let no_head = strip_tag_block(html, "head");
    let no_style = strip_tag_block(&no_head, "style");
    let no_script = strip_tag_block(&no_style, "script");

    let mut normalized = String::with_capacity(no_script.len());
    let mut pos = 0;
    let bytes = no_script.as_bytes();
    while pos < bytes.len() {
        if bytes[pos] == b'<'
            && let Some(rel_gt) = no_script[pos..].find('>')
        {
            let tag = &no_script[pos..pos + rel_gt + 1];
            let tag_lower = tag.to_ascii_lowercase();
            let compact: String = tag_lower
                .chars()
                .filter(|c| !c.is_ascii_whitespace())
                .collect();
            if matches!(
                compact.as_str(),
                "<br>"
                    | "<br/>"
                    | "</p>"
                    | "</div>"
                    | "</li>"
                    | "</blockquote>"
                    | "</tr>"
                    | "</h1>"
                    | "</h2>"
                    | "</h3>"
                    | "</h4>"
                    | "</h5>"
                    | "</h6>"
            ) {
                normalized.push('\n');
            } else if matches!(compact.as_str(), "</td>" | "</th>") {
                normalized.push(' ');
            }
            pos += rel_gt + 1;
            continue;
        }
        let ch = no_script[pos..].chars().next().unwrap();
        normalized.push(ch);
        pos += ch.len_utf8();
    }

    normalized
        .replace("&nbsp;", " ")
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
        .replace("&middot;", "\u{00b7}")
        .lines()
        .map(str::trim_end)
        .collect::<Vec<_>>()
        .join("\n")
        .trim()
        .to_owned()
}

pub fn has_explicit_html_tags(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    const TAG_PREFIXES: &[&str] = &[
        "<b>",
        "<strong>",
        "<i>",
        "<em>",
        "<u>",
        "<p>",
        "<p ",
        "<br>",
        "<br/>",
        "<br />",
        "<ul>",
        "<ol>",
        "<li>",
        "<a ",
        "<blockquote>",
        "<div>",
        "<div ",
        "<span>",
        "<span ",
        "<table",
        "<img ",
        "<h1>",
        "<h2>",
        "<h3>",
    ];
    TAG_PREFIXES.iter().any(|pat| lower.contains(pat))
}

/// Convert composer text into `(plain_body, optional_body_html)` based on `html_mode`.
pub fn compose_to_body_and_html(raw: &str, html_mode: bool) -> (String, Option<String>) {
    if !html_mode {
        return (raw.to_owned(), None);
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return (String::new(), None);
    }
    let has_tags = has_explicit_html_tags(trimmed);
    let inner_html = if has_tags {
        trimmed.replace('\n', "<br>\n")
    } else {
        escape_html_text(trimmed).replace('\n', "<br>\n")
    };
    let html = format!(
        "<div style=\"font-family:-apple-system,BlinkMacSystemFont,'Segoe UI',Roboto,sans-serif;font-size:14px;line-height:1.55;\">{inner_html}</div>"
    );
    let plain = if has_tags {
        strip_html_tags(trimmed)
    } else {
        raw.to_owned()
    };
    (plain, Some(html))
}

fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = y - if m <= 2 { 1 } else { 0 };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64;
    let m_adj = if m > 2 { m - 3 } else { m + 9 } as u64;
    let doy = (153 * m_adj + 2) / 5 + (d as u64) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + (doe as i64) - 719_468
}

/// Parse a `datetime-local` input (`YYYY-MM-DDTHH:MM` or `YYYY-MM-DDTHH:MM:SS`) into a Unix timestamp (UTC).
pub fn normalize_custom_datetime(raw: &str) -> Option<i64> {
    let trimmed = raw.trim().trim_end_matches('Z');
    let (date_part, time_part) = trimmed.split_once('T')?;
    let mut d_parts = date_part.split('-');
    let year: i64 = d_parts.next()?.parse().ok()?;
    let month: u32 = d_parts.next()?.parse().ok()?;
    let day: u32 = d_parts.next()?.parse().ok()?;
    if d_parts.next().is_some() || !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let mut t_parts = time_part.split(':');
    let hour: i64 = t_parts.next()?.parse().ok()?;
    let min: i64 = t_parts.next()?.parse().ok()?;
    let sec: i64 = t_parts
        .next()
        .map(|s| s.parse::<i64>())
        .transpose()
        .ok()?
        .unwrap_or(0);
    if !(0..=23).contains(&hour) || !(0..=59).contains(&min) || !(0..=59).contains(&sec) {
        return None;
    }
    let days = days_from_civil(year, month, day);
    Some(days * 86_400 + hour * 3600 + min * 60 + sec)
}

pub fn is_image_library_item(item: &LibraryItem) -> bool {
    if item
        .mime
        .as_deref()
        .is_some_and(|m| m.to_ascii_lowercase().starts_with("image/"))
    {
        return true;
    }
    let name = item
        .filename
        .as_deref()
        .or(item.name.as_deref())
        .unwrap_or_default()
        .to_ascii_lowercase();
    matches!(
        name.rsplit('.').next(),
        Some("png" | "jpg" | "jpeg" | "gif" | "webp" | "svg")
    )
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SignatureFields {
    pub name: String,
    pub title: String,
    pub company: String,
    pub phone: String,
    pub website: String,
}

pub fn build_signature_html_and_plain(
    fields: &SignatureFields,
    logo_src: Option<&str>,
) -> (String, String) {
    let mut plain_lines = Vec::new();
    if !fields.name.trim().is_empty() {
        plain_lines.push(fields.name.trim().to_owned());
    }
    let role_line = [fields.title.trim(), fields.company.trim()]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" · ");
    if !role_line.is_empty() {
        plain_lines.push(role_line.clone());
    }
    if !fields.phone.trim().is_empty() {
        plain_lines.push(fields.phone.trim().to_owned());
    }
    if !fields.website.trim().is_empty() {
        plain_lines.push(fields.website.trim().to_owned());
    }
    let plain = plain_lines.join("\n");

    let mut html = String::from(
        "<table cellpadding=\"0\" cellspacing=\"0\" style=\"font-family:-apple-system,BlinkMacSystemFont,'Segoe UI',Roboto,sans-serif;font-size:13px;line-height:1.45;color:#1a1d21;border-top:1px solid #e5e7eb;padding-top:10px;margin-top:12px;\"><tr>",
    );
    if let Some(src) = logo_src.filter(|s| !s.trim().is_empty()) {
        let safe_src = escape_html_text(src.trim());
        html.push_str(&format!(
            "<td style=\"padding-right:12px;vertical-align:top;\"><img src=\"{safe_src}\" alt=\"Logo\" style=\"max-height:56px;max-width:140px;border-radius:4px;display:block;\"></td>"
        ));
    }
    html.push_str("<td style=\"vertical-align:top;\">");
    if !fields.name.trim().is_empty() {
        html.push_str(&format!(
            "<div style=\"font-weight:600;font-size:14px;\">{}</div>",
            escape_html_text(fields.name.trim())
        ));
    }
    if !role_line.is_empty() {
        html.push_str(&format!(
            "<div style=\"color:#4b5563;\">{}</div>",
            escape_html_text(&role_line)
        ));
    }
    if !fields.phone.trim().is_empty() {
        html.push_str(&format!(
            "<div style=\"color:#4b5563;\">{}</div>",
            escape_html_text(fields.phone.trim())
        ));
    }
    if !fields.website.trim().is_empty() {
        let site = fields.website.trim();
        let safe_site = escape_html_text(site);
        let href = if site.starts_with("http://") || site.starts_with("https://") {
            safe_site.clone()
        } else {
            format!("https://{safe_site}")
        };
        html.push_str(&format!(
            "<div><a href=\"{href}\" style=\"color:#1d4ed8;text-decoration:none;\">{safe_site}</a></div>"
        ));
    }
    html.push_str("</td></tr></table>");
    (plain, html)
}

pub const MAX_SIG_INLINE_IMAGE_BYTES: usize = 512 * 1024;
pub const MAX_SIG_HTML_CHARS: usize = 65_536;
pub const SIG_INLINE_UPLOAD_THRESHOLD_BYTES: usize = 32 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExtractedDataUriImage {
    pub val_start: usize,
    pub val_end: usize,
    pub mime: String,
    pub bytes: Vec<u8>,
    pub filename: String,
}

fn find_img_src_data_uri(
    tag: &str,
    tag_offset: usize,
    index: usize,
) -> Option<ExtractedDataUriImage> {
    let bytes = tag.as_bytes();
    let mut i = 4; // skip "<img"
    while i < bytes.len() {
        while i < bytes.len() && (bytes[i].is_ascii_whitespace() || bytes[i] == b'/') {
            i += 1;
        }
        if i >= bytes.len() || bytes[i] == b'>' {
            break;
        }
        let name_start = i;
        while i < bytes.len()
            && !bytes[i].is_ascii_whitespace()
            && bytes[i] != b'='
            && bytes[i] != b'>'
        {
            i += 1;
        }
        let attr_name = &tag[name_start..i];
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() || bytes[i] != b'=' {
            continue;
        }
        i += 1;
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let (val_start, val_end) = if bytes[i] == b'"' || bytes[i] == b'\'' {
            let q = bytes[i];
            i += 1;
            let s = i;
            while i < bytes.len() && bytes[i] != q {
                i += 1;
            }
            let e = i;
            if i < bytes.len() {
                i += 1;
            }
            (s, e)
        } else {
            let s = i;
            while i < bytes.len() && !bytes[i].is_ascii_whitespace() && bytes[i] != b'>' {
                i += 1;
            }
            (s, i)
        };
        if !attr_name.eq_ignore_ascii_case("src") {
            continue;
        }
        let val = tag[val_start..val_end].trim();
        let lower = val.to_ascii_lowercase();
        let (mime, ext, prefix_len) = if lower.starts_with("data:image/png;base64,") {
            ("image/png", "png", "data:image/png;base64,".len())
        } else if lower.starts_with("data:image/jpeg;base64,") {
            ("image/jpeg", "jpg", "data:image/jpeg;base64,".len())
        } else if lower.starts_with("data:image/jpg;base64,") {
            ("image/jpeg", "jpg", "data:image/jpg;base64,".len())
        } else if lower.starts_with("data:image/gif;base64,") {
            ("image/gif", "gif", "data:image/gif;base64,".len())
        } else if lower.starts_with("data:image/webp;base64,") {
            ("image/webp", "webp", "data:image/webp;base64,".len())
        } else {
            return None;
        };
        let b64_raw: String = val[prefix_len..]
            .chars()
            .filter(|c| !c.is_ascii_whitespace())
            .collect();
        let decoded = base64::engine::general_purpose::STANDARD
            .decode(b64_raw.as_bytes())
            .ok()?;
        if decoded.is_empty() || decoded.len() > MAX_SIG_INLINE_IMAGE_BYTES {
            return None;
        }
        return Some(ExtractedDataUriImage {
            val_start: tag_offset + val_start,
            val_end: tag_offset + val_end,
            mime: mime.to_owned(),
            bytes: decoded,
            filename: format!("signature-image-{index}.{ext}"),
        });
    }
    None
}

/// Find `<img ... src="data:image/(png|jpeg|gif|webp);base64,...">` tags in signature HTML.
pub fn extract_data_uri_images(html: &str) -> Vec<ExtractedDataUriImage> {
    let mut found = Vec::new();
    let mut pos = 0;
    let bytes = html.as_bytes();
    while pos < bytes.len() {
        let Some(rel_lt) = html[pos..].find('<') else {
            break;
        };
        let tag_start = pos + rel_lt;
        let is_img = html.get(tag_start + 1..tag_start + 4).is_some_and(|s| {
            s.eq_ignore_ascii_case("img")
                && html[tag_start + 4..]
                    .chars()
                    .next()
                    .is_some_and(|c| c.is_ascii_whitespace() || c == '/' || c == '>')
        });
        let mut i = tag_start + 1;
        let mut quote: Option<u8> = None;
        while i < bytes.len() {
            let b = bytes[i];
            if let Some(q) = quote {
                if b == q {
                    quote = None;
                }
            } else if b == b'"' || b == b'\'' {
                quote = Some(b);
            } else if b == b'>' {
                i += 1;
                break;
            }
            i += 1;
        }
        let tag_end = i;
        if is_img
            && let Some(img) =
                find_img_src_data_uri(&html[tag_start..tag_end], tag_start, found.len())
        {
            found.push(img);
        }
        pos = tag_end;
    }
    found
}

pub fn apply_signature_image_replacements(
    html: &str,
    replacements: &[(usize, usize, String)],
) -> String {
    if replacements.is_empty() {
        return html.to_owned();
    }
    let mut out = String::with_capacity(html.len());
    let mut cursor = 0;
    for (start, end, cid) in replacements {
        if *start >= cursor && *end <= html.len() {
            out.push_str(&html[cursor..*start]);
            out.push_str(cid);
            cursor = *end;
        }
    }
    out.push_str(&html[cursor..]);
    out
}

/// Map a folder name to an icon name (from `crate::ui::Icon`) and display label.
pub fn folder_icon_and_label(folder: &str) -> (&'static str, String) {
    let trimmed = folder.trim();
    let tail = trimmed.rsplit(['/', '.']).next().unwrap_or(trimmed).trim();
    let lower = tail.to_ascii_lowercase();
    match lower.as_str() {
        "inbox" => ("folder", "Inbox".to_owned()),
        "sent" | "sent items" | "sent messages" => ("send", "Sent".to_owned()),
        "drafts" | "draft" => ("edit", "Drafts".to_owned()),
        "archive" | "all mail" => ("library", "Archive".to_owned()),
        "trash" | "deleted" | "deleted items" | "bin" => ("trash", "Trash".to_owned()),
        "spam" | "junk" | "junk e-mail" | "junk email" => ("alert", "Spam".to_owned()),
        _ => (
            "folder",
            if trimmed.is_empty() {
                "Folder".to_owned()
            } else {
                trimmed.to_owned()
            },
        ),
    }
}

/// Whether a message lacks the `\Seen` IMAP flag.
pub fn is_unread(msg: &MailMessageInfo) -> bool {
    !msg.flags
        .iter()
        .any(|f| f.eq_ignore_ascii_case("\\Seen") || f.eq_ignore_ascii_case("seen"))
}

/// Whether a message carries the `\Flagged` IMAP flag.
pub fn is_starred(msg: &MailMessageInfo) -> bool {
    msg.flags
        .iter()
        .any(|f| f.eq_ignore_ascii_case("\\Flagged") || f.eq_ignore_ascii_case("flagged"))
}

/// Filter a slice of messages by `All`, `Unread`, or `Starred`.
pub fn filter_messages(messages: &[MailMessageInfo], filter: MailFilter) -> Vec<MailMessageInfo> {
    messages
        .iter()
        .filter(|msg| match filter {
            MailFilter::All => true,
            MailFilter::Unread => is_unread(msg),
            MailFilter::Starred => is_starred(msg),
        })
        .cloned()
        .collect()
}

/// Format a reply subject without duplicating `Re:`.
pub fn format_reply_subject(subject: &str) -> String {
    let trimmed = subject.trim();
    if trimmed.len() >= 3 && trimmed[..3].eq_ignore_ascii_case("re:") {
        trimmed.to_owned()
    } else if trimmed.is_empty() {
        "Re:".to_owned()
    } else {
        format!("Re: {trimmed}")
    }
}

/// Format a forward subject without duplicating `Fwd:`.
pub fn format_forward_subject(subject: &str) -> String {
    let trimmed = subject.trim();
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("fwd:") || lower.starts_with("fw:") {
        trimmed.to_owned()
    } else if trimmed.is_empty() {
        "Fwd:".to_owned()
    } else {
        format!("Fwd: {trimmed}")
    }
}

/// Format a quoted reply body.
pub fn format_reply_quote(msg: &MailMessageInfo) -> String {
    let mut out = String::from("\n\n");
    out.push_str(&format!("On {}, {} wrote:\n", msg.date, msg.from));
    for line in msg.body.lines() {
        out.push_str("> ");
        out.push_str(line);
        out.push('\n');
    }
    out
}

/// Format a forwarded message body.
pub fn format_forward_quote(msg: &MailMessageInfo) -> String {
    let mut out = String::from("\n\n---------- Forwarded message ----------\n");
    out.push_str(&format!("From: {}\n", msg.from));
    if !msg.to.trim().is_empty() {
        out.push_str(&format!("To: {}\n", msg.to));
    }
    out.push_str(&format!("Date: {}\n", msg.date));
    out.push_str(&format!("Subject: {}\n\n", msg.subject));
    out.push_str(&msg.body);
    out
}

/// Build the pre-filled chat prompt for **"Ask bot"**.
pub fn format_ask_bot_prompt(account: Option<&str>, folder: &str, msg: &MailMessageInfo) -> String {
    let acct = account
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("default");
    format!(
        "Help me with this email (account: {acct}, folder: {folder}, UID: {}):\nFrom: {}\nSubject: {}\n\n",
        msg.uid, msg.from, msg.subject
    )
}

/// Split comma- or semicolon-separated email addresses into a trimmed list.
pub fn parse_recipients(raw: &str) -> Vec<String> {
    raw.split([',', ';'])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}

/// Human-readable byte size for attachments.
pub fn format_bytes(size: usize) -> String {
    if size < 1024 {
        format!("{size} B")
    } else if size < 1024 * 1024 {
        format!("{:.1} KB", size as f64 / 1024.0)
    } else {
        format!("{:.1} MB", size as f64 / (1024.0 * 1024.0))
    }
}

/// Set or clear one flag on a message. The server reports flags without the
/// leading backslash (`Seen`), the UI used to write them with it (`\Seen`); both
/// spellings count as the same flag.
pub fn toggle_flag_local(msg: &mut MailMessageInfo, flag: &str, on: bool) {
    let bare = flag.trim_start_matches('\\');
    msg.flags
        .retain(|f| !f.trim_start_matches('\\').eq_ignore_ascii_case(bare));
    if on {
        msg.flags.push(bare.to_owned());
    }
}

pub fn update_message_flags_in_list(
    messages: &mut [MailMessageInfo],
    uid: u32,
    flag: &str,
    on: bool,
) {
    if let Some(item) = messages.iter_mut().find(|m| m.uid == uid) {
        toggle_flag_local(item, flag, on);
    }
}

/// One entry of the rendered list: a day heading or a message row.
pub enum ListItem {
    Day(&'static str),
    Row(Box<MailMessageInfo>, ThreadInfo),
}

/// Group, order and label the visible messages. With `threaded` set, each
/// conversation shows its newest message with a count; expanded conversations list
/// the older ones under it.
pub fn build_list_items(
    rows: &[MailMessageInfo],
    threaded: bool,
    expanded: &BTreeSet<String>,
    now: i64,
    offset: i64,
) -> Vec<ListItem> {
    let mut items: Vec<ListItem> = Vec::new();
    let mut last_bucket: Option<DayBucket> = None;
    let mut push_day = |items: &mut Vec<ListItem>, msg: &MailMessageInfo| {
        if let Some(ts) = parse_mail_date(&msg.date) {
            let bucket = day_bucket(ts, now, offset);
            if last_bucket != Some(bucket) {
                last_bucket = Some(bucket);
                items.push(ListItem::Day(bucket.label()));
            }
        }
    };
    if !threaded {
        for msg in rows {
            push_day(&mut items, msg);
            items.push(ListItem::Row(Box::new(msg.clone()), ThreadInfo::default()));
        }
        return items;
    }
    let keyed: Vec<(u32, String)> = rows.iter().map(|m| (m.uid, m.thread_key.clone())).collect();
    for (key, uids) in group_threads(&keyed) {
        let Some(head) = rows.iter().find(|m| m.uid == uids[0]) else {
            continue;
        };
        let open = expanded.contains(&key);
        push_day(&mut items, head);
        items.push(ListItem::Row(
            Box::new(head.clone()),
            ThreadInfo {
                count: uids.len(),
                expanded: open,
                is_child: false,
            },
        ));
        if open {
            for uid in &uids[1..] {
                if let Some(child) = rows.iter().find(|m| m.uid == *uid) {
                    items.push(ListItem::Row(
                        Box::new(child.clone()),
                        ThreadInfo {
                            count: 1,
                            expanded: false,
                            is_child: true,
                        },
                    ));
                }
            }
        }
    }
    items
}

/// The address mail is sent from for the active mailbox (used to leave yourself out
/// of Reply all).
pub fn own_address_of(status: &Option<MailStatus>, account: &Option<String>) -> String {
    let Some(status) = status else {
        return String::new();
    };
    let wanted = account.clone().unwrap_or_default();
    status
        .accounts
        .iter()
        .find(|a| a.account == wanted)
        .and_then(|a| a.username.clone())
        .or_else(|| status.username.clone())
        .unwrap_or_default()
}

/// Send-later choices `(label, unix time)` on the member's own clock.
pub fn send_later_presets(now: i64, offset_min: i64) -> [(&'static str, i64); 3] {
    let local = now + offset_min * 60;
    // 1970-01-01 was a Thursday; 0 = Sunday.
    let dow = (local.div_euclid(86_400) + 4).rem_euclid(7);
    let to_monday = match (8 - dow).rem_euclid(7) {
        0 => 7,
        d => d,
    };
    [
        ("In 1 hour", now + 3600),
        ("Tomorrow 09:00", local_time_at(now, offset_min, 1, 9)),
        (
            "Next Monday 09:00",
            local_time_at(now, offset_min, to_monday, 9),
        ),
    ]
}

/// A typed `YYYY-MM-DD HH:MM` on the member's clock, as unix time.
pub fn parse_local_datetime(raw: &str, offset_min: i64) -> Option<i64> {
    let normalized = raw.trim().replacen(' ', "T", 1);
    normalize_custom_datetime(&normalized).map(|t| t - offset_min * 60)
}

/// What the reader shows: the plain body, or the HTML reduced to safe text.
/// Nothing is ever fetched for it.
pub fn readable_body(msg: &MailMessageInfo) -> String {
    if !msg.body.trim().is_empty() {
        return msg.body.clone();
    }
    msg.body_html
        .as_deref()
        .map(strip_html_tags)
        .unwrap_or_default()
}

/// Only web addresses may be opened from a message.
pub fn is_web_link(url: &str) -> bool {
    let lower = url.trim().to_ascii_lowercase();
    lower.starts_with("https://") || lower.starts_with("http://")
}

/// Days since the Unix epoch to a civil (year, month, day), Howard Hinnant's algorithm.
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + if m <= 2 { 1 } else { 0 };
    (year, m as u32, d as u32)
}

/// Format a Unix timestamp (seconds) as an RFC 3339 UTC stamp, `YYYY-MM-DDTHH:MM:SSZ`.
pub fn format_unix_rfc3339(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let hour = rem / 3600;
    let min = (rem % 3600) / 60;
    let sec = rem % 60;
    let (year, month, day) = civil_from_days(days);
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{min:02}:{sec:02}Z")
}
