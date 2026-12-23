//! The settings file DeskDive is started with. SeraBot owns it and rewrites it
//! before every launch, so an edited copy never takes effect.
//!
//! Key names come from DeskDive v0.4.2 `src/config/mod.rs` (`AppConfig`,
//! `RoleRoutes`, `ControlSettings`, `UiSettings`, `WatchConfig`). Those structs
//! use `deny_unknown_fields`, so a wrong key makes DeskDive refuse to start.

use std::path::{Path, PathBuf};

use super::control::ControlMode;

/// Name of the settings file, next to the version folder.
pub const FILE_NAME: &str = "deskdive.toml";

/// The whole file for one mode. No path, name or other member data goes in it.
pub fn render(mode: ControlMode) -> String {
    // `ExecutionMode` is snake_case: standard, step_confirm, dry_run, guide.
    // Guide captures the screen but blocks all mouse and keyboard input.
    let execution_mode = match mode {
        ControlMode::View => "guide",
        ControlMode::Control => "standard",
    };
    format!(
        r#"# Written by SeraBot before every start. Changes here are overwritten.
version = 1

[routing]
speech = "disabled"
brain = "disabled"
decide = "local"
motor = "direct"
verify = "os"

[control]
execution_mode = "{execution_mode}"
unknown_text_focus = "block"
action_block_enabled = false
wake_enabled = false

[ui]
share_annotations = false

[watch]
enabled = false
allow_remote = false
"#
    )
}

/// Write the file under `root` and return its path.
pub fn write(root: &Path, mode: ControlMode) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(root)?;
    let path = root.join(FILE_NAME);
    std::fs::write(&path, render(mode))?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every key v0.4.2 accepts in the sections SeraBot writes, copied from the
    /// structs named in the module docs.
    fn accepted(section: &str) -> &'static [&'static str] {
        match section {
            "" => &["version"],
            "routing" => &["speech", "brain", "decide", "motor", "verify"],
            "control" => &[
                "interrupt_on_external_input",
                "unknown_text_focus",
                "conversational_pointing",
                "wayland_monitor",
                "wayland_restore_token",
                "wayland_input",
                "execution_mode",
                "pacing",
                "wake_enabled",
                "wake_words",
                "early_asr_ms",
                "min_silence_ms",
                "min_speech_ms",
                "max_session_micro_usd",
                "model_timeout_secs",
                "monitor_id",
                "verify_roi",
                "action_block_enabled",
                "x11_repeat_key_gap_ms",
                "speech_eot",
            ],
            "ui" => &[
                "share_annotations",
                "locale",
                "hud_scale",
                "skin",
                "motion_trail",
                "hud_anchor",
                "hud_style",
                "onboarding_completed",
            ],
            "watch" => &[
                "enabled",
                "interval_ms",
                "allow_remote",
                "max_calls",
                "condition",
            ],
            other => panic!("DeskDive v0.4.2 has no section {other} that SeraBot uses"),
        }
    }

    fn keys(text: &str) -> Vec<(String, String, String)> {
        let mut section = String::new();
        let mut out = Vec::new();
        for line in text.lines().map(str::trim) {
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if let Some(name) = line.strip_prefix('[') {
                section = name.trim_end_matches(']').to_owned();
                continue;
            }
            let (key, value) = line.split_once(" = ").expect("key = value");
            out.push((section.clone(), key.to_owned(), value.to_owned()));
        }
        out
    }

    #[test]
    fn only_keys_that_v0_4_2_accepts_are_written() {
        for mode in [ControlMode::View, ControlMode::Control] {
            for (section, key, _) in keys(&render(mode)) {
                assert!(
                    accepted(&section).contains(&key.as_str()),
                    "[{section}] {key}"
                );
            }
        }
    }

    #[test]
    fn no_model_is_used_and_view_only_blocks_input() {
        let value = |mode, section: &str, key: &str| {
            keys(&render(mode))
                .into_iter()
                .find(|(s, k, _)| s == section && k == key)
                .map(|(_, _, v)| v)
                .unwrap()
        };
        for mode in [ControlMode::View, ControlMode::Control] {
            assert_eq!(value(mode, "", "version"), "1");
            assert_eq!(value(mode, "routing", "speech"), "\"disabled\"");
            assert_eq!(value(mode, "routing", "brain"), "\"disabled\"");
            assert_eq!(value(mode, "routing", "decide"), "\"local\"");
            assert_eq!(value(mode, "routing", "motor"), "\"direct\"");
            assert_eq!(value(mode, "routing", "verify"), "\"os\"");
            // No provider means no address to send anything to, and no stills.
            assert!(!render(mode).contains("providers"));
            assert!(!render(mode).contains("screenshots"));
            assert!(!render(mode).contains("uplinks"));
        }
        assert_eq!(
            value(ControlMode::View, "control", "execution_mode"),
            "\"guide\""
        );
        assert_eq!(
            value(ControlMode::Control, "control", "execution_mode"),
            "\"standard\""
        );
    }
}
