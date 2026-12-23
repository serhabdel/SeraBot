#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

#[cfg(any(windows, feature = "ui-check"))]
mod ui;
#[cfg(any(windows, feature = "ui-check"))]
mod ui_bot_health;
#[cfg(any(windows, feature = "ui-check"))]
mod ui_bots;
#[cfg(any(windows, feature = "ui-check"))]
mod ui_boundaries;
#[cfg(any(windows, feature = "ui-check"))]
mod ui_browser;
#[cfg(any(windows, feature = "ui-check"))]
mod ui_cards;
#[cfg(any(windows, feature = "ui-check"))]
mod ui_composio;
#[cfg(any(windows, feature = "ui-check"))]
mod ui_computer;
#[cfg(any(windows, feature = "ui-check"))]
mod ui_connectors;
#[cfg(any(windows, feature = "ui-check"))]
mod ui_custom_tools;
#[cfg(any(windows, feature = "ui-check"))]
mod ui_dock;
#[cfg(any(windows, feature = "ui-check"))]
mod ui_evals;
#[cfg(any(windows, feature = "ui-check"))]
mod ui_files;
#[cfg(any(windows, feature = "ui-check"))]
mod ui_home;
#[cfg(any(windows, feature = "ui-check"))]
mod ui_integrations;
#[cfg(any(windows, feature = "ui-check"))]
mod ui_job_search;
#[cfg(any(windows, feature = "ui-check"))]
mod ui_jobs;
#[cfg(any(windows, feature = "ui-check"))]
mod ui_library;
#[cfg(any(windows, feature = "ui-check"))]
mod ui_live_view;
#[cfg(any(windows, feature = "ui-check"))]
mod ui_logs;
#[cfg(any(windows, feature = "ui-check"))]
mod ui_mail;
#[cfg(any(windows, feature = "ui-check"))]
mod ui_mail_actions;
#[cfg(any(windows, feature = "ui-check"))]
mod ui_mail_compose;
#[cfg(any(windows, feature = "ui-check"))]
mod ui_mail_list;
#[cfg(any(windows, feature = "ui-check"))]
mod ui_mail_reader;
#[cfg(any(windows, feature = "ui-check"))]
mod ui_marketplace;
#[cfg(any(windows, feature = "ui-check"))]
mod ui_mcp_accounts;
#[cfg(any(windows, feature = "ui-check"))]
mod ui_members;
#[cfg(any(windows, feature = "ui-check"))]
mod ui_memory_review;
#[cfg(any(windows, feature = "ui-check"))]
mod ui_net_relay;
#[cfg(any(windows, feature = "ui-check"))]
mod ui_ops;
#[cfg(any(windows, feature = "ui-check"))]
mod ui_projects;
#[cfg(any(windows, feature = "ui-check"))]
mod ui_prompts;
#[cfg(any(windows, feature = "ui-check"))]
mod ui_settings;
#[cfg(any(windows, feature = "ui-check"))]
mod ui_settings_page;
#[cfg(any(windows, feature = "ui-check"))]
mod ui_skill_proposals;
#[cfg(any(windows, feature = "ui-check"))]
mod ui_tasks;
#[cfg(any(windows, feature = "ui-check"))]
mod ui_triage;
#[cfg(any(windows, feature = "ui-check"))]
mod ui_usage;
#[cfg(any(windows, feature = "ui-check"))]
mod ui_usage_insights;
#[cfg(any(windows, feature = "ui-check"))]
mod ui_vault;
#[cfg(any(windows, feature = "ui-check"))]
mod ui_whatsapp_link;
#[cfg(any(windows, feature = "ui-check"))]
mod ui_widgets;
#[cfg(any(windows, feature = "ui-check"))]
mod ui_workflows;

fn main() {
    if std::env::args()
        .skip(1)
        .any(|arg| arg == "--version" || arg == "-V")
    {
        use std::io::Write;
        let _ = writeln!(
            std::io::stdout(),
            "serabot-desktop {}",
            env!("CARGO_PKG_VERSION")
        );
        return;
    }
    #[cfg(windows)]
    ui::run();
    #[cfg(not(windows))]
    eprintln!("serabot-desktop is a Windows desktop application.");
}
