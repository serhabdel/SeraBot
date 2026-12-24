//! One file per page. A page owns its `State`, its `view` and its `SCENES`,
//! and never reaches into another page's state.

pub mod bots;
pub mod browser;
pub mod chat;
pub mod connect;
pub mod conversations;
pub mod home;
pub mod integrations;
pub mod library;
pub mod logs;
pub mod mail;
pub mod memory;
pub mod palette;
pub mod projects;
pub mod providers;
pub mod settings;
pub mod tasks;
pub mod usage;
pub mod vault;
pub mod workflows;

/// View-only state of every page (open menus, text being typed, filters).
/// Everything that matters after a restart lives in `Session`.
#[derive(Default)]
pub struct Pages {
    pub bots: bots::State,
    pub browser: browser::State,
    pub chat: chat::State,
    pub connect: connect::State,
    pub conversations: conversations::State,
    pub home: home::State,
    pub integrations: integrations::State,
    pub library: library::State,
    pub logs: logs::State,
    pub mail: mail::State,
    pub memory: memory::State,
    pub palette: palette::State,
    pub projects: projects::State,
    pub providers: providers::State,
    pub settings: settings::State,
    pub tasks: tasks::State,
    #[allow(dead_code)]
    // the usage page is barely started (docs/wip-0.75.5.md); nothing reads its state yet
    pub usage: usage::State,
    pub vault: vault::State,
    pub workflows: workflows::State,
}
