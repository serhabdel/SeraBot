//! Small text rules copied from the Dioxus chat, and the few shapes the chat repeats.

use std::collections::BTreeMap;
use std::time::{SystemTime, UNIX_EPOCH};

use rune::{Color, El, Icon, TextStyle, el, row, text};
use rune_kit::{Badge, BadgeVariant, Button, ButtonVariant, IconButton, IconButtonVariant, Kit};
use serabot_desktop::session::Session;
use serabot_desktop::{SPECIALIST_TOOLS, Selection, chat_feed};

use crate::app::App;

/// Reading width of the transcript and the composer.
pub const COLUMN: f32 = 760.0;
/// How long "Copied" stays on a button.
pub const COPIED_MS: i64 = 1_500;
/// How long a pressed decision stays disabled while its request travels.
pub const BUSY_MS: i64 = 4_000;

pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|since| i64::try_from(since.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

/// `YYYY-MM-DD` of a day counted from 1970-01-01.
fn date_from_days(days: i64) -> String {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}")
}

pub fn today() -> String {
    date_from_days(now_ms().div_euclid(86_400_000))
}

pub fn stamp(raw: &str) -> String {
    raw.chars().take(16).collect::<String>().replace('T', " ")
}

/// `14:05` today, `Mar 4 14:05` otherwise.
pub fn msg_stamp(raw: &str, today: &str) -> String {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let Some(time) = raw.get(11..16) else {
        return stamp(raw);
    };
    let date = raw.get(..10).unwrap_or_default();
    if date == today {
        return time.to_owned();
    }
    let month = date.get(5..7).and_then(|m| m.parse::<usize>().ok());
    let day = date.get(8..10).and_then(|d| d.parse::<u32>().ok());
    match (
        month.and_then(|m| MONTHS.get(m.wrapping_sub(1)).copied()),
        day,
    ) {
        (Some(month), Some(day)) => format!("{month} {day} {time}"),
        _ => stamp(raw),
    }
}

/// The last segment of a model id. A long one keeps its end, where versions differ.
pub fn short_model(model: &str) -> String {
    let name = model.rsplit('/').next().unwrap_or(model);
    let count = name.chars().count();
    if count > 26 {
        format!("…{}", name.chars().skip(count - 24).collect::<String>())
    } else {
        name.to_owned()
    }
}

/// `claude-sonnet-5` reads better as `Claude Sonnet 5`.
pub fn human_model(model: &str) -> String {
    let base = model.strip_suffix("-latest").unwrap_or(model);
    base.split(['-', '_'])
        .filter(|word| !word.is_empty())
        .map(|word| {
            let mut letters = word.chars();
            match letters.next() {
                Some(first) => first.to_uppercase().chain(letters).collect::<String>(),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn size_label(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    let value = bytes as f64;
    if value < KB {
        format!("{bytes} B")
    } else if value < KB * KB {
        format!("{:.1} KB", value / KB)
    } else {
        format!("{:.1} MB", value / (KB * KB))
    }
}

pub fn mention_query(text: &str) -> Option<String> {
    let at = text.rfind('@')?;
    if at > 0
        && !text
            .get(..at)
            .is_some_and(|head| head.ends_with(char::is_whitespace))
    {
        return None;
    }
    let tail = text.get(at + 1..)?;
    let plain = tail
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
    (tail.len() <= 32 && plain).then(|| tail.to_owned())
}

pub fn slash_query(text: &str) -> Option<String> {
    let line = text.rsplit('\n').next().unwrap_or(text);
    let rest = line.strip_prefix('/')?;
    (!rest.chars().any(char::is_whitespace)).then(|| rest.to_owned())
}

pub fn insert_mention_text(text: &str, id: &str) -> String {
    let head = text
        .rfind('@')
        .and_then(|at| text.get(..at))
        .unwrap_or(text);
    format!("{head}@{id} ")
}

pub fn insert_slash_text(text: &str, id: &str) -> String {
    let line_start = text.rfind('\n').map_or(0, |at| at + 1);
    format!("{}{id} ", text.get(..line_start).unwrap_or_default())
}

/// `(id, name)` of the bots an @ may name.
pub fn mention_bots(session: &Session, query: &str) -> Vec<(String, String)> {
    let needle = query.to_lowercase();
    session
        .state
        .listed_bots
        .iter()
        .map(|bot| (bot.id.clone(), session.bot_display_name(&bot.id)))
        .filter(|(id, name)| {
            id.to_lowercase().contains(&needle) || name.to_lowercase().contains(&needle)
        })
        .collect()
}

pub fn mention_connectors(session: &Session, query: &str) -> Vec<String> {
    let needle = query.to_lowercase();
    session
        .state
        .connectors
        .iter()
        .map(|connector| connector.id.clone())
        .filter(|id| id.to_lowercase().contains(&needle))
        .collect()
}

/// `(id, name, description)` of the skills a / may load.
pub fn slash_skills(session: &Session, query: &str) -> Vec<(String, String, String)> {
    let needle = query.to_lowercase();
    session
        .state
        .listed_skills
        .iter()
        .filter(|skill| {
            skill.id.to_lowercase().contains(&needle) || skill.name.to_lowercase().contains(&needle)
        })
        .map(|skill| {
            (
                skill.id.clone(),
                skill.name.clone(),
                skill.description.clone(),
            )
        })
        .collect()
}

pub fn slash_tools(query: &str) -> Vec<&'static str> {
    let needle = query.to_lowercase();
    SPECIALIST_TOOLS
        .iter()
        .copied()
        .filter(|tool| {
            tool.contains(&needle)
                || capability_label(tool).is_some_and(|l| l.to_lowercase().contains(&needle))
        })
        .collect()
}

pub fn capability_label(tool: &str) -> Option<&'static str> {
    Some(match tool {
        "deck_build" => "Slide decks",
        "docx_build" | "docx_import" | "docx_edit" | "docx_inspect" | "docx_read" => {
            "Word documents"
        }
        "xlsx_build" | "xlsx_import" | "xlsx_edit" | "xlsx_inspect" | "xlsx_read" => {
            "Excel workbooks"
        }
        "pptx_import" | "pptx_inspect" | "pptx_read" | "pptx_edit" | "pptx_pdf" => {
            "PowerPoint decks"
        }
        "pdf_inspect" | "pdf_read" | "pdf_edit" | "pdf_merge" | "pdf_split" | "pdf_stamp"
        | "pdf_forms" | "pdf_build" => "PDF pages",
        "image_inspect" | "image_resize" | "image_convert" => "Images",
        "local_list" | "local_search" | "local_stat" | "local_read" | "local_write"
        | "local_import" | "local_export" => "Folders on this PC",
        "pc_observe" | "pc_act" | "pc_status" => "This PC's screen, mouse and keyboard",
        "xlsx_analyze" | "timesheet_analyze" => "Spreadsheet analysis",
        "rag_search" | "document_index" => "Document search",
        "fetch_url" | "watch_now" | "firecrawl_scrape" | "firecrawl_map" | "firecrawl_search"
        | "firecrawl_crawl" | "exa_search" | "exa_get_contents" => "Web research",
        "audio_transcribe" | "audio_understand" => "Audio notes",
        "elevenlabs_mcp_search_tools" | "elevenlabs_mcp_describe_tool" | "elevenlabs_mcp_call" => {
            "ElevenLabs tools"
        }
        "onedrive_upload" | "onedrive_list" | "onedrive_download" | "onedrive_search"
        | "onedrive_recent" | "onedrive_info" => "OneDrive files",
        "github_search_repos"
        | "github_list_issues"
        | "github_get_issue"
        | "github_create_issue"
        | "github_comment_issue"
        | "github_get_file" => "GitHub",
        "todoist_list_tasks" | "todoist_add_task" | "todoist_complete_task" => "Todoist tasks",
        "slack_list_channels" | "slack_read_channel" | "slack_post_message" => "Slack",
        "whatsapp_phone_info"
        | "whatsapp_list_templates"
        | "whatsapp_send_message"
        | "whatsapp_send_template" => "WhatsApp",
        "skill_list" | "skill_search" | "skill_load" => "Skills",
        "delegate" => "Team handoffs",
        _ => return None,
    })
}

/// `auto` or `provider|model`, as the picker's rows spell it.
pub fn parse_model_value(raw: &str) -> Selection {
    match raw.split_once('|') {
        Some((provider, model)) if provider != "auto" => Selection {
            provider: provider.to_owned(),
            model: model.to_owned(),
            account: None,
        },
        _ => Selection::auto(),
    }
}

/// The account to use with a picked model: the one chosen in the picker, or the one
/// already in use with that provider. An empty choice means "any account".
pub fn picked_account(
    draft: &Selection,
    picked: &BTreeMap<String, String>,
    raw: &str,
) -> Option<String> {
    let provider = raw.split_once('|')?.0;
    match picked.get(provider) {
        Some(account) => (!account.is_empty()).then(|| account.clone()),
        None => (draft.provider == provider)
            .then(|| draft.account.clone())
            .flatten(),
    }
}

/// A reply trimmed and capped for the memory store. `None` when nothing is left.
pub fn pin_memory_content(reply: &str) -> Option<String> {
    const MAX_PINNED_MEMORY_CHARS: usize = 4_000;
    let cleaned: String = reply
        .trim()
        .chars()
        .filter(|c| !c.is_control() || matches!(c, '\n' | '\r' | '\t'))
        .take(MAX_PINNED_MEMORY_CHARS)
        .collect();
    let trimmed = cleaned.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

/// The first line of a message, short enough for one row.
pub fn preview(text: &str, chars: usize) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= chars {
        return flat;
    }
    let cut: String = flat.chars().take(chars).collect();
    format!("{}…", cut.trim_end())
}

/// Dashes in sentences that come from shared code read as commas here.
pub fn plain(text: &str) -> String {
    text.replace(" \u{2014} ", ", ")
}

pub fn matches_find(row_text: &str, needle: &str) -> bool {
    !needle.is_empty() && chat_feed::row_matches(row_text, needle)
}

// Shapes

/// One line that ends in an ellipsis when it does not fit.
pub fn line(value: impl Into<String>, font: TextStyle, color: Color) -> El {
    text(value.into())
        .font(font)
        .color(color)
        .truncate()
        .min_w(0.0)
        .shrink()
}

/// Text on as many lines as it needs.
pub fn para(value: impl Into<String>, font: TextStyle, color: Color) -> El {
    text(value.into())
        .font(font)
        .color(color)
        .wrap()
        .min_w(0.0)
        .max_w_full()
}

pub fn badge(k: &Kit, label: impl Into<String>, variant: BadgeVariant) -> El {
    Badge::new(label)
        .variant(variant)
        .font(k.ty.small_medium)
        .truncate()
        .build(k)
}

pub fn ghost_icon(
    k: &Kit,
    icon: &'static Icon,
    label: &str,
    on_press: impl Fn(&mut App) + 'static,
) -> El {
    IconButton::new(icon)
        .label(label.to_owned())
        .help(label.to_owned())
        .variant(IconButtonVariant::Ghost)
        .side(28.0)
        .on_press(on_press)
        .build(k)
}

pub fn button(
    k: &Kit,
    label: &str,
    variant: ButtonVariant,
    on_press: impl Fn(&mut App) + 'static,
) -> El {
    Button::new(label.to_owned())
        .variant(variant)
        .on_press(on_press)
        .build(k)
}

/// A bot's round mark: its initial on a quiet disc.
pub fn avatar(k: &Kit, glyph: &str, side: f32) -> El {
    let shown: String = glyph.chars().take(2).collect();
    el().size(side, side)
        .radius(side / 2.0)
        .center()
        .fill(k.c.layer_02)
        .border(1.0, k.c.border_weak)
        .a11y_hidden()
        .child(text(shown).font(k.ty.small_medium).color(k.c.text_accent))
}

/// A full-width pressable line of a list or popover.
pub fn press_row(k: &Kit, key: String, active: bool, content: El) -> El {
    row()
        .key(key)
        .role("button")
        .focusable(true)
        .w_full()
        .min_h(36.0)
        .items_center()
        .gap(8.0)
        .px(10.0)
        .py(6.0)
        .radius(k.radius.sm)
        .fill(if active {
            k.c.layer_02
        } else {
            Color::TRANSPARENT
        })
        .hover_fill(k.c.hover)
        .child(content.grow(1.0).min_w(0.0))
}
