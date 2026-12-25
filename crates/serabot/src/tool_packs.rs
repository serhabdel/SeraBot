//! Server-defined on-demand tool packs (`v0.74.46`).
//!
//! Sending ~120+ tool schemas on every turn burns ~15k–30k input tokens before
//! the conversation even begins. Partitioning optional/heavy capability suites
//! into server-defined packs keeps the default prompt lean (~18–22 core tools)
//! while auto-preloading relevant packs from specialist manifests, attached
//! files, or clear user intent — and letting the model pull any additional pack
//! mid-turn with [`PACK_LIST_TOOL`] / [`PACK_LOAD_TOOL`].
//!
//! Security invariants:
//! - Pack definitions live in static server code, never in user or model input.
//! - Loading a pack only affects which already-authorized tools from
//!   `ToolContext.allowed_tools` are advertised in the prompt / wire schemas;
//!   it never grants unauthorized tools or bypasses `DESTRUCTIVE_TOOLS` /
//!   `require_approval` / UID scoping.

use std::collections::{BTreeSet, HashSet};

use async_trait::async_trait;
use serde_json::{Value, json};

use crate::error::{Result, SeraError};
use crate::gateway::{Tool, ToolContext, ToolOutput, ToolRegistry, ToolSpec};

pub const PACK_LIST_TOOL: &str = "pack_list";
pub const PACK_LOAD_TOOL: &str = "pack_load";
pub const PACK_LOADED_DATA_KEY: &str = "pack_loaded";

/// Static definition of an on-demand tool pack.
#[derive(Debug, Clone, Copy)]
pub struct ToolPack {
    pub id: &'static str,
    pub description: &'static str,
    pub tools: &'static [&'static str],
}

pub const TOOL_PACKS: &[ToolPack] = &[
    ToolPack {
        id: "office",
        description: "PDF, Word (DOCX), Excel (XLSX), PowerPoint (PPTX), decks, timesheets, RAG document indexing & search",
        tools: &[
            "pdf_inspect",
            "pdf_read",
            "pdf_edit",
            "pdf_merge",
            "pdf_split",
            "pdf_stamp",
            "pdf_forms",
            "pdf_build",
            "pdf_patch",
            "xlsx_inspect",
            "xlsx_read",
            "xlsx_analyze",
            "xlsx_build",
            "xlsx_edit",
            "xlsx_import",
            "deck_build",
            "timesheet_analyze",
            "document_index",
            "rag_search",
            "docx_build",
            "docx_import",
            "docx_pdf",
            "docx_edit",
            "docx_inspect",
            "docx_read",
            "research_report_build",
            "pptx_import",
            "pptx_pdf",
            "pptx_inspect",
            "pptx_read",
            "pptx_edit",
        ],
    },
    ToolPack {
        id: "browser",
        description: "Live server Chromium automation (navigate, snapshot, click, type, forms, screenshots, downloads, deep crawl)",
        tools: &[
            "browser_navigate",
            "browser_snapshot",
            "browser_click",
            "browser_type",
            "browser_fill_credentials",
            "browser_account_status",
            "browser_press",
            "browser_screenshot",
            "browser_close",
            "browser_tabs",
            "browser_new_tab",
            "browser_find",
            "browser_wait",
            "browser_select",
            "browser_check",
            "browser_scroll",
            "browser_hover",
            "browser_upload",
            "browser_download",
            "browser_pdf",
            "browser_dismiss_banners",
            "browser_forget_logins",
            "browser_mouse",
            "browser_drag",
            "browser_select_text",
            "browser_copy",
            "browser_dialog",
            "watch_now",
            "firecrawl_crawl",
            "firecrawl_map",
            "firecrawl_extract",
            "exa_search",
            "exa_get_contents",
        ],
    },
    ToolPack {
        id: "image",
        description: "Image inspection, crop, rotate, resize, brightness/contrast adjust, compression, PDF<->images",
        tools: &[
            "image_inspect",
            "image_resize",
            "image_convert",
            "image_crop",
            "image_rotate",
            "image_adjust",
            "image_compress",
            "images_to_pdf",
            "pdf_to_images",
        ],
    },
    ToolPack {
        id: "local",
        description: "Owner's local PC shared folders via desktop relay (list, search, read, brief, import, write, export)",
        tools: &[
            "local_list",
            "local_search",
            "local_stat",
            "local_read",
            "local_read_many",
            "local_extract",
            "local_brief",
            "local_import",
            "local_write",
            "local_export",
        ],
    },
    // 0.75.5: granted to main only, through its `tools = ["all"]`. Inert until
    // the owner starts a session on the PC; every action asks for approval.
    ToolPack {
        id: "computer",
        description: "See and use the owner's own PC while the owner has a computer control session on (look at the screen, click, type, keys; every action needs approval)",
        tools: &["pc_observe", "pc_act", "pc_status"],
    },
    ToolPack {
        id: "mail",
        description: "Native SMTP/IMAP mailbox and AgentMail tools (folders, search, read, reply, draft, send, flags, move, delete)",
        tools: &[
            "mail_send",
            "mail_reply",
            "mail_draft",
            "mail_triage",
            "mail_list",
            "mail_read",
            "mail_folders",
            "mail_search",
            "mail_flag",
            "mail_move",
            "mail_delete",
            "agentmail_inboxes_list",
            "agentmail_send",
        ],
    },
    ToolPack {
        id: "cloud",
        description: "Cloud storage, Google/Outlook Workspace, GitHub, Notion, Todoist, Slack, and Composio app connectors",
        tools: &[
            "onedrive_list",
            "onedrive_search",
            "onedrive_recent",
            "onedrive_info",
            "onedrive_download",
            "onedrive_upload",
            "gmail_list_messages",
            "outlook_list_messages",
            "outlook_calendar_list_events",
            "google_drive_list",
            "google_sheets_read",
            "google_calendar_list_events",
            "notion_query_database",
            "github_search_repos",
            "github_list_issues",
            "github_get_issue",
            "github_get_file",
            "github_create_issue",
            "github_comment_issue",
            "todoist_list_tasks",
            "todoist_add_task",
            "todoist_complete_task",
            "slack_list_channels",
            "slack_read_channel",
            "slack_post_message",
            "calendar_events",
            "tasks_list",
            "tasks_create",
            "composio_search_tools",
            "composio_connect",
            "composio_execute",
        ],
    },
    ToolPack {
        id: "social",
        description: "Social media post extraction, audio transcription/understanding, image generation & ElevenLabs voice",
        tools: &[
            "social_extract",
            "audio_transcribe",
            "audio_understand",
            "openrouter_generate_image",
            "elevenlabs_mcp_search_tools",
            "elevenlabs_mcp_describe_tool",
            "elevenlabs_mcp_call",
        ],
    },
    ToolPack {
        id: "projects",
        description: "Server workspace project folders and owner-configured project check harness",
        tools: &[
            "project_list",
            "project_create",
            "project_file",
            "project_check",
        ],
    },
    ToolPack {
        id: "jobs",
        description: "Job search profile, Moroccan job-board matching, dossier checklists, and application tracker",
        tools: &[
            "job_search",
            "job_dossier_checklist",
            "job_profile_get",
            "job_profile_set",
            "job_watch_now",
            "job_sources_list",
            "job_sources_set",
            "job_application_add",
            "job_application_update",
            "job_applications_list",
        ],
    },
    ToolPack {
        id: "vault",
        description: "Per-user credential Vault listing and secure secret request cards",
        tools: &["vault_list", "vault_request_secret"],
    },
    ToolPack {
        id: "fleet",
        description: "Bot fleet configuration, model listing, subagent handoff status & retry, and marketplace suggestions",
        tools: &[
            "bot_list",
            "bot_read",
            "model_list",
            "handoff_status",
            "bot_set_route",
            "bot_set_enabled",
            "bot_set_delegates",
            "subagent_retry",
            "suggest_marketplace_app",
        ],
    },
    ToolPack {
        id: "python",
        description: "Managed Python 3 workspace with pre-installed PDF, Office, data & chart libraries (reportlab, python-docx, openpyxl, python-pptx, pandas, matplotlib, pypdfium2) plus dynamic pip wheels",
        tools: &["python_run", "python_packages"],
    },
    ToolPack {
        id: "custom",
        description: "Per-member reusable Custom Tools Studio (list, inspect, save, delete Python or HTTPS webhook tools)",
        tools: &[
            "custom_tool_list",
            "custom_tool_get",
            "custom_tool_save",
            "custom_tool_delete",
        ],
    },
    ToolPack {
        id: "routines",
        description: "Scheduled routines: list, create/update, toggle, delete, and run recurring member schedules",
        tools: &[
            "routine_list",
            "routine_save",
            "routine_toggle",
            "routine_delete",
            "routine_run",
        ],
    },
];

/// Look up a pack definition by exact id.
pub fn find_pack(id: &str) -> Option<&'static ToolPack> {
    let clean = id.trim();
    TOOL_PACKS.iter().find(|pack| pack.id == clean)
}

/// Which pack owns `tool_name`, or `None` if the tool is always-loaded core.
pub fn pack_for_tool(tool_name: &str) -> Option<&'static str> {
    TOOL_PACKS
        .iter()
        .find(|pack| pack.tools.contains(&tool_name))
        .map(|pack| pack.id)
}

/// Whether `tool_name` should be advertised in the current turn given `active_packs`.
/// Core tools (not in any pack) are always advertised. When `packs_enabled` is
/// false, everything in `allowed_tools` is advertised.
pub fn is_tool_visible(
    tool_name: &str,
    packs_enabled: bool,
    active_packs: &BTreeSet<String>,
) -> bool {
    if !packs_enabled {
        return true;
    }
    match pack_for_tool(tool_name) {
        None => true,
        Some(pack_id) => active_packs.contains(pack_id),
    }
}

/// Pack ids from [`TOOL_PACKS`] that have at least one authorized, registered
/// tool for this turn and are not yet in `active_packs`.
pub fn available_unloaded_packs(
    allowed_tools: &HashSet<String>,
    active_packs: &BTreeSet<String>,
    is_registered: impl Fn(&str) -> bool,
) -> Vec<&'static ToolPack> {
    TOOL_PACKS
        .iter()
        .filter(|pack| !active_packs.contains(pack.id))
        .filter(|pack| {
            pack.tools
                .iter()
                .any(|tool| allowed_tools.contains(*tool) && is_registered(tool))
        })
        .collect()
}

/// Deterministically pre-load packs before step 1 so routine turns avoid an
/// extra `pack_load` round trip:
/// - Explicit specialist manifests (when `!bot_tools_all`) load any pack whose
///   tools the specialist explicitly lists.
/// - `ask_mode` pre-loads `office` (`rag_search`).
/// - Attached files pre-load `office` / `python` / `image` / `social` by extension.
/// - Clear user intent keywords pre-load matching packs.
pub fn auto_preload_packs(
    bot_tools: &[String],
    ask_mode: bool,
    attachment_names: &[&str],
    prompt_text: &str,
    allowed_tools: &HashSet<String>,
    is_registered: impl Fn(&str) -> bool,
) -> BTreeSet<String> {
    let mut packs = BTreeSet::new();
    let bot_tools_all = bot_tools.iter().any(|t| t == "all");
    if !bot_tools_all {
        for tool in bot_tools {
            if let Some(pack_id) = pack_for_tool(tool)
                && allowed_tools.contains(tool.as_str())
                && is_registered(tool)
            {
                packs.insert(pack_id.to_owned());
            }
        }
    }
    if ask_mode {
        packs.insert("office".to_owned());
    }
    for filename in attachment_names {
        let ext = filename
            .rsplit('.')
            .next()
            .unwrap_or_default()
            .to_ascii_lowercase();
        match ext.as_str() {
            "pdf" | "docx" | "doc" | "xlsx" | "xlsm" | "xls" | "ods" | "csv" | "tsv" | "pptx"
            | "ppt" => {
                packs.insert("office".to_owned());
                packs.insert("python".to_owned());
            }
            "py" | "json" | "parquet" | "sqlite" => {
                packs.insert("python".to_owned());
            }
            "png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp" | "tiff" => {
                packs.insert("image".to_owned());
            }
            "mp3" | "wav" | "ogg" | "m4a" | "flac" | "opus" | "webm" => {
                packs.insert("social".to_owned());
            }
            _ => {}
        }
    }

    let lower = prompt_text.to_ascii_lowercase();
    let has_any = |needles: &[&str]| needles.iter().any(|n| lower.contains(n));

    if has_any(&[
        "pdf",
        "docx",
        "word",
        "excel",
        "xlsx",
        "spreadsheet",
        "workbook",
        "pptx",
        "powerpoint",
        "slide",
        "slides",
        "deck",
        "presentation",
        "timesheet",
        "csv",
        "document",
        "rag",
    ]) {
        packs.insert("office".to_owned());
    }
    if has_any(&[
        "python",
        "reportlab",
        "openpyxl",
        "python-docx",
        "python-pptx",
        "pandas",
        "matplotlib",
        "chart",
        "plot",
        "graph",
        "script",
        "qrcode",
        "qr code",
        "pdf",
        "excel",
        "xlsx",
        "docx",
        "pptx",
        "csv",
        "diagram",
        "data analysis",
        "pivot",
        "formula",
    ]) {
        packs.insert("python".to_owned());
    }
    if has_any(&[
        "custom tool",
        "custom_tool",
        "webhook tool",
        "create a tool",
        "build a tool",
        "reusable tool",
    ]) {
        packs.insert("custom".to_owned());
    }
    if has_any(&[
        "mail",
        "email",
        "inbox",
        "imap",
        "smtp",
        "hostinger",
        "reply to",
        "agentmail",
    ]) {
        packs.insert("mail".to_owned());
    }
    if has_any(&[
        "browser",
        "website",
        "webpage",
        "click",
        "screenshot",
        "scroll",
        "fill form",
        "login to",
        "sign in to",
        "crawl",
        "http://",
        "https://",
    ]) {
        packs.insert("browser".to_owned());
    }
    if has_any(&[
        "image", "photo", "picture", "crop", "resize", "rotate", "compress",
    ]) {
        packs.insert("image".to_owned());
    }
    if has_any(&[
        "local folder",
        "my pc",
        "my computer",
        "desktop folder",
        "shared folder",
        "local_",
    ]) {
        packs.insert("local".to_owned());
    }
    if has_any(&[
        "computer control",
        "control my pc",
        "control my computer",
        "use my pc",
        "use my computer",
        "my screen",
        "my desktop",
        "see my screen",
        "see my desktop",
        "look at my screen",
        "look at my desktop",
        "watch my screen",
        "your screen",
        "your desktop",
        "deskdive",
        "pc_observe",
        "pc_act",
        "pc_status",
        "click on my",
        "type on my",
        "mouse and keyboard",
    ]) {
        packs.insert("computer".to_owned());
    }
    if has_any(&[
        "onedrive",
        "google drive",
        "google sheet",
        "calendar",
        "gmail",
        "outlook",
        "notion",
        "todoist",
        "slack",
        "github",
        "task",
        "meeting",
    ]) {
        packs.insert("cloud".to_owned());
    }
    if has_any(&[
        "instagram",
        "tiktok",
        "linkedin",
        "youtube",
        "facebook",
        "pinterest",
        "reddit",
        "threads",
        "x.com",
        "twitter",
        "transcribe",
        "audio",
        "voice",
        "elevenlabs",
        "generate image",
    ]) {
        packs.insert("social".to_owned());
    }
    if has_any(&["project", "cargo check", "build check", "workspace"]) {
        packs.insert("projects".to_owned());
    }
    if has_any(&[
        "job ",
        "jobs",
        "jobfinder",
        "offre",
        "emploi",
        "candidature",
        "cv",
        "resume",
        "recruiter",
    ]) {
        packs.insert("jobs".to_owned());
    }
    if has_any(&[
        "vault",
        "password",
        "credential",
        "secret",
        "api key",
        "login",
    ]) {
        packs.insert("vault".to_owned());
    }
    if has_any(&[
        "bot",
        "fleet",
        "delegate",
        "teammate",
        "model",
        "route",
        "handoff",
        "marketplace",
    ]) {
        packs.insert("fleet".to_owned());
    }
    if has_any(&[
        "routine",
        "schedule",
        "every day",
        "every morning",
        "every week",
        "every weekday",
        "every monday",
        "recurring",
        "cron",
    ]) {
        packs.insert("routines".to_owned());
    }

    // Keep only packs that actually have at least one allowed & registered tool.
    packs.retain(|id| {
        find_pack(id).is_some_and(|pack| {
            pack.tools
                .iter()
                .any(|t| allowed_tools.contains(*t) && is_registered(t))
        })
    });
    packs
}

/// Register the two always-available pack discovery/loading tools (`pack_list` and `pack_load`).
pub fn register_pack_tools(registry: &mut ToolRegistry) -> Result<()> {
    registry.register(PackListTool)?;
    registry.register(PackLoadTool)?;
    Ok(())
}

pub struct PackListTool;

#[async_trait]
impl Tool for PackListTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: PACK_LIST_TOOL.into(),
            description:
                "List on-demand capability tool packs (office, python, custom, routines, browser, image, local, mail, cloud, social, projects, jobs, vault, fleet, computer) you can load with pack_load when needed."
                    .into(),
            parameters: json!({
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }),
            external_effect: false,
        }
    }

    async fn execute(&self, _args: Value, context: &ToolContext) -> Result<ToolOutput> {
        let mut packs = Vec::new();
        for pack in TOOL_PACKS {
            let count = pack
                .tools
                .iter()
                .filter(|t| context.allowed_tools.contains(**t))
                .count();
            if count == 0 {
                continue;
            }
            packs.push(json!({
                "id": pack.id,
                "description": pack.description,
                "tool_count": count,
            }));
        }
        let body = json!({ "packs": packs });
        Ok(ToolOutput {
            content: serde_json::to_string_pretty(&body)?,
            data: Some(body),
            ..ToolOutput::default()
        })
    }
}

pub struct PackLoadTool;

#[async_trait]
impl Tool for PackLoadTool {
    fn spec(&self) -> ToolSpec {
        let pack_ids: Vec<&str> = TOOL_PACKS.iter().map(|p| p.id).collect();
        ToolSpec {
            name: PACK_LOAD_TOOL.into(),
            description:
                "Load an on-demand tool pack so its full tools and schemas become active immediately on the next step of this turn."
                    .into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "pack": {
                        "type": "string",
                        "enum": pack_ids,
                        "description": "Pack id from pack_list"
                    }
                },
                "required": ["pack"],
                "additionalProperties": false
            }),
            external_effect: false,
        }
    }

    async fn execute(&self, args: Value, context: &ToolContext) -> Result<ToolOutput> {
        let pack_id = args
            .get("pack")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| SeraError::Validation("pack is required".into()))?;
        let Some(pack) = find_pack(pack_id) else {
            return Err(SeraError::Validation(format!(
                "unknown tool pack '{pack_id}'; call pack_list to see valid pack ids"
            )));
        };
        let available: Vec<&'static str> = pack
            .tools
            .iter()
            .copied()
            .filter(|tool| context.allowed_tools.contains(*tool))
            .collect();
        if available.is_empty() {
            return Err(SeraError::Forbidden(format!(
                "tool pack '{pack_id}' has no authorized tools for this bot/turn"
            )));
        }
        let data = json!({
            PACK_LOADED_DATA_KEY: pack.id,
            "description": pack.description,
            "tools": available,
        });
        let content = format!(
            "Loaded tool pack '{}' ({} tools now available on your next step): {}",
            pack.id,
            available.len(),
            available.join(", ")
        );
        Ok(ToolOutput {
            content,
            data: Some(data),
            ..ToolOutput::default()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_pack_tool_is_known_and_packs_are_disjoint() {
        let known: HashSet<&'static str> = crate::tools::known_tool_names().into_iter().collect();
        let mut seen = HashSet::new();
        for pack in TOOL_PACKS {
            assert!(!pack.id.is_empty());
            assert!(!pack.tools.is_empty());
            for &tool in pack.tools {
                assert!(
                    seen.insert(tool),
                    "tool '{tool}' appears in more than one pack"
                );
                // Feature-gated docx/pptx tools may be absent from known_tool_names
                // only when the corresponding feature is compiled out.
                let feature_gated_absent = (!cfg!(feature = "docx")
                    && (tool.starts_with("docx_") || tool == "research_report_build"))
                    || (!cfg!(feature = "pptx") && tool.starts_with("pptx_"));
                if !feature_gated_absent {
                    assert!(
                        known.contains(tool),
                        "pack '{}' references unknown tool '{tool}'",
                        pack.id
                    );
                }
            }
        }
        assert!(find_pack("python").is_some());
        assert!(find_pack("custom").is_some());
        assert!(find_pack("routines").is_some());
    }

    #[test]
    fn core_tools_stay_lean_and_always_visible() {
        let empty = BTreeSet::new();
        let mut core = Vec::new();
        for tool in crate::collaboration::SHARED_TOOLS {
            if is_tool_visible(tool, true, &empty) {
                core.push(*tool);
            }
        }
        assert!(
            core.len() <= 20,
            "expected <= 20 core shared tools, got {}: {:?}",
            core.len(),
            core
        );
        assert!(is_tool_visible("tavily_search", true, &empty));
        assert!(is_tool_visible("memory_save", true, &empty));
        assert!(is_tool_visible("conversation_library", true, &empty));
        assert!(is_tool_visible("skill_propose", true, &empty));
        assert!(is_tool_visible(PACK_LIST_TOOL, true, &empty));
        assert!(is_tool_visible(PACK_LOAD_TOOL, true, &empty));
        assert!(!is_tool_visible("browser_click", true, &empty));
        assert!(!is_tool_visible("pdf_read", true, &empty));
        assert!(!is_tool_visible("xlsx_edit", true, &empty));
        assert!(!is_tool_visible("python_run", true, &empty));
        assert!(!is_tool_visible("custom_tool_save", true, &empty));
        assert!(!is_tool_visible("routine_save", true, &empty));
    }

    #[test]
    fn auto_preload_detects_attachments_keywords_and_specialists() {
        let allowed: HashSet<String> = crate::tools::known_tool_names()
            .into_iter()
            .map(str::to_owned)
            .collect();

        // Plain greeting on main ("all") loads zero extra packs.
        let loaded = auto_preload_packs(&["all".into()], false, &[], "Hello!", &allowed, |_| true);
        assert!(
            loaded.is_empty(),
            "expected no packs on greeting: {loaded:?}"
        );

        // Spreadsheet attachment pre-loads office and python without any extra round-trip.
        let loaded = auto_preload_packs(
            &["all".into()],
            false,
            &["Q4_budget.xlsx"],
            "Check this file",
            &allowed,
            |_| true,
        );
        assert!(loaded.contains("office"));
        assert!(loaded.contains("python"));

        // Chart/Python and custom tool prompts preload their respective packs.
        let loaded = auto_preload_packs(
            &["all".into()],
            false,
            &[],
            "Plot a matplotlib chart and save it",
            &allowed,
            |_| true,
        );
        assert!(loaded.contains("python"));

        let loaded = auto_preload_packs(
            &["all".into()],
            false,
            &[],
            "Can you build a custom tool webhook for invoices?",
            &allowed,
            |_| true,
        );
        assert!(loaded.contains("custom"));

        let loaded = auto_preload_packs(
            &["all".into()],
            false,
            &[],
            "Create a recurring routine every Monday at 8am",
            &allowed,
            |_| true,
        );
        assert!(loaded.contains("routines"));

        // Specialist bot explicitly naming mail tools pre-loads mail automatically.
        let loaded = auto_preload_packs(
            &["mail_list".into(), "mail_read".into()],
            false,
            &[],
            "Any updates?",
            &allowed,
            |_| true,
        );
        assert!(loaded.contains("mail"));

        // Computer control keywords pre-load the computer pack so the pc_*
        // tools become visible without a pack_load round trip.
        for prompt in [
            "Can you look at my screen?",
            "See my desktop and tell me what is open",
            "Use my computer to click the OK button",
            "Control my PC for a moment",
            "What is on my screen right now?",
        ] {
            let loaded =
                auto_preload_packs(&["all".into()], false, &[], prompt, &allowed, |_| true);
            assert!(loaded.contains("computer"), "prompt: {prompt}");
        }
        // A plain greeting still loads nothing.
        let loaded = auto_preload_packs(&["all".into()], false, &[], "Hello!", &allowed, |_| true);
        assert!(!loaded.contains("computer"));
    }

    #[tokio::test]
    async fn pack_load_validates_and_respects_context_allowlist() {
        let tool = PackLoadTool;
        let ctx = ToolContext {
            user_id: "u1".into(),
            actor: "u1".into(),
            bot: "main".into(),
            task_id: None,
            turn_id: None,
            conversation_id: Some("dir:main".into()),
            allowed_tools: HashSet::from(["pdf_read".to_owned(), "xlsx_read".to_owned()]),
            require_approval: HashSet::new(),
        };
        let out = tool.execute(json!({"pack": "office"}), &ctx).await.unwrap();
        assert_eq!(out.data.unwrap()[PACK_LOADED_DATA_KEY], "office");

        // Pack whose tools are not in allowed_tools is forbidden.
        assert!(tool.execute(json!({"pack": "mail"}), &ctx).await.is_err());
    }
}
