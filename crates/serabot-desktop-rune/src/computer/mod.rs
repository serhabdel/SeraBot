//! Computer control on this PC through DeskDive (0.75.5,
//! `docs/specs/deskdive-computer-control.md`).
//!
//! UI-free. [`install`] fetches and checks the one pinned release, [`config`]
//! writes the settings file DeskDive is started with, [`mcp`] speaks JSON-RPC
//! lines with the child process, and [`control`] owns the session: which bot,
//! view only or control, how long, and what is refused. Nothing here runs until
//! the person presses Start on this PC.

pub mod config;
pub mod control;
pub mod install;
pub mod mcp;

pub use control::{
    Computer, ControlMode, EndReason, InstallView, LiveState, LiveView, Notice, PhaseView,
    PollView, RecentAction, Snapshot, StartRequest,
};
pub use install::{InstallError, InstallStatus};
