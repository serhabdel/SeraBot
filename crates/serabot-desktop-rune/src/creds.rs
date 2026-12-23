//! Non-secret settings and secure session-token storage for the console.
//!
//! The server origin lives in `%APPDATA%\SeraBot\settings.json`. The session token
//! never touches that file: on Windows it is stored in the Windows Credential
//! Manager through the `keyring` crate. Non-Windows builds (WSL tests) keep the
//! token in a process-local map only. No token is ever logged or written to
//! disk, and no environment variable can supply one.

use crate::{default_server_url, valid_id, valid_speaker, valid_token, validate_endpoint};
use secrecy::SecretString;
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Path, PathBuf},
};
use zeroize::Zeroize;

/// Windows Credential Manager service name. Never holds the token itself.
pub const CREDENTIAL_SERVICE: &str = "SeraBotRune";
/// Windows Credential Manager account name for the session token. The name is
/// kept from earlier releases so an existing saved token keeps working.
pub const CREDENTIAL_ACCOUNT: &str = "owner-api-token";

const SETTINGS_FILE: &str = "settings.json";
const TEMP_SETTINGS_FILE: &str = "settings.json.tmp";

/// Maximum number of pinned conversations or bots in the sidebar/inspector.
pub const MAX_PINS: usize = 24;

/// Non-secret persisted settings. Only the server origin, UI theme and the
/// pin list are stored.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct Settings {
    #[serde(default)]
    pub server: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub theme: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pins: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prefs: Option<UiPrefs>,
    /// Seconds the sign-in waits for the browser. Unset means the default;
    /// a stored value is clamped to 1–15 minutes when it is read or written.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sign_in_timeout_secs: Option<u64>,
    /// Unix seconds when the saved session ends, as the server reported it at
    /// sign-in. Not a secret: the token itself stays in the credential store,
    /// and this value is what lets an expired token be rejected on load.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_expires_at: Option<u64>,
}

/// The stored sign-in wait, kept inside the range the sign-in accepts.
fn sanitize_timeout(secs: Option<u64>) -> Option<u64> {
    secs.map(|secs| {
        secs.clamp(
            crate::signin::SIGN_IN_TIMEOUT_MIN_SECS,
            crate::signin::SIGN_IN_TIMEOUT_MAX_SECS,
        )
    })
}

/// Look-and-feel and chat preferences of this device (0.17). Local only:
/// nothing here is sent to the server.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default)]
pub struct UiPrefs {
    /// `small`, `normal` or `large`.
    pub text_size: String,
    pub reduce_motion: bool,
    /// Show a message when a bot is waiting for the user's OK.
    pub notify_approvals: bool,
    /// Enter sends the message (Shift+Enter adds a line); off means Ctrl+Enter sends.
    pub enter_sends: bool,
    /// Show `:::hand` notes in a handwriting font (0.74.3). Off renders
    /// them as plain paragraphs. Local only, like the rest of `UiPrefs`.
    pub handwritten_notes: bool,
    /// Models starred in the picker, as `provider|model` (0.74.14).
    pub favorite_models: Vec<String>,
    /// Models chosen lately, newest first (0.74.14).
    pub recent_models: Vec<String>,
    /// Last-used Library layout: `list` or `grid` (0.74.40).
    pub library_view_mode: String,
    /// Opt-in local `rust-analyzer` LSP assistance on Projects workspace (0.75.0).
    #[serde(default)]
    pub lsp_enabled: bool,
    /// Optional explicit path to `rust-analyzer` binary (0.75.0).
    #[serde(default)]
    pub rust_analyzer_path: Option<String>,
}

impl Default for UiPrefs {
    fn default() -> Self {
        Self {
            text_size: "normal".into(),
            reduce_motion: false,
            notify_approvals: true,
            enter_sends: true,
            handwritten_notes: true,
            favorite_models: Vec::new(),
            recent_models: Vec::new(),
            library_view_mode: "list".into(),
            lsp_enabled: false,
            rust_analyzer_path: None,
        }
    }
}

impl UiPrefs {
    /// Fold an unknown stored text size or library view mode back to the default.
    pub fn sanitized(mut self) -> Self {
        if !matches!(self.text_size.as_str(), "small" | "normal" | "large") {
            self.text_size = "normal".into();
        }
        if !matches!(self.library_view_mode.as_str(), "list" | "grid") {
            self.library_view_mode = "list".into();
        }
        crate::picker_search::sanitize_values(
            &mut self.favorite_models,
            crate::picker_search::MAX_FAVORITES,
        );
        crate::picker_search::sanitize_values(
            &mut self.recent_models,
            crate::picker_search::MAX_RECENT,
        );
        self
    }
}

/// A pin is either a bot id slug (`analyst`) or a full conversation id
/// (`dir:analyst`, `room:review`, `windows-owner`, or a numeric chat id).
pub fn valid_pin_id(id: &str) -> bool {
    if !valid_id(id) {
        return false;
    }
    if valid_speaker(id) {
        return true;
    }
    id == "windows-owner"
        || id.chars().all(|c| c.is_ascii_digit())
        || ["sec:", "grp:", "dir:", "room:"]
            .iter()
            .any(|prefix| id.starts_with(prefix))
}

/// Keep only valid, unique pins in first-seen order, capped at [`MAX_PINS`].
pub fn sanitize_pins(pins: Vec<String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for pin in pins {
        if out.len() >= MAX_PINS {
            break;
        }
        if valid_pin_id(&pin) && !out.iter().any(|kept| kept == &pin) {
            out.push(pin);
        }
    }
    out
}

/// Toggle one pin in place. Returns `true` when the list changed. Invalid
/// ids, duplicates already present and a full list are no-ops.
pub fn toggle_pin_in_list(pins: &mut Vec<String>, id: &str) -> bool {
    if !valid_pin_id(id) {
        return false;
    }
    if let Some(position) = pins.iter().position(|pin| pin == id) {
        pins.remove(position);
        return true;
    }
    if pins.len() >= MAX_PINS {
        return false;
    }
    pins.push(id.to_owned());
    true
}

/// `%APPDATA%\SeraBot` on Windows, `$HOME/.config/SeraBot` elsewhere.
/// `SERABOT_SETTINGS_DIR` overrides both for manual testing.
pub fn settings_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("SERABOT_SETTINGS_DIR") {
        let path = PathBuf::from(dir);
        if !path.as_os_str().is_empty() {
            return Some(path);
        }
    }
    #[cfg(windows)]
    {
        std::env::var_os("APPDATA").map(|base| PathBuf::from(base).join("SeraBotRune"))
    }
    #[cfg(not(windows))]
    {
        std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config").join("SeraBotRune"))
    }
}

/// Load settings from the platform location, falling back to defaults.
pub fn load_settings() -> Settings {
    settings_dir()
        .map(|dir| load_settings_from(&dir))
        .unwrap_or_default()
}

/// Save settings to the platform location.
pub fn save_settings(settings: &Settings) -> Result<(), String> {
    let dir = settings_dir()
        .ok_or_else(|| "No application settings directory is available.".to_owned())?;
    save_settings_to(&dir, settings)
}

/// Load settings from an explicit directory. Absent or malformed files return
/// defaults; a stored origin is re-validated before it is trusted.
pub fn load_settings_from(dir: &Path) -> Settings {
    let Ok(text) = fs::read_to_string(dir.join(SETTINGS_FILE)) else {
        return Settings::default();
    };
    let Ok(settings) = serde_json::from_str::<Settings>(&text) else {
        return Settings::default();
    };
    let theme = settings.theme.and_then(|theme| match theme.as_str() {
        "dark" | "light" | "system" => Some(theme),
        _ => None,
    });
    let pins = settings
        .pins
        .map(sanitize_pins)
        .filter(|pins| !pins.is_empty());
    let prefs = settings.prefs.map(UiPrefs::sanitized);
    let sign_in_timeout_secs = sanitize_timeout(settings.sign_in_timeout_secs);
    let session_expires_at = settings.session_expires_at.filter(|at| *at > 0);
    match validate_endpoint(settings.server.trim()) {
        Ok(url) => Settings {
            server: url.origin().ascii_serialization(),
            theme,
            pins,
            prefs,
            sign_in_timeout_secs,
            session_expires_at,
        },
        Err(_) => Settings {
            server: String::new(),
            theme,
            pins,
            prefs,
            sign_in_timeout_secs,
            session_expires_at,
        },
    }
}

/// Write settings atomically. Only a validated origin (or an empty value) is
/// accepted; this function never receives token material.
pub fn save_settings_to(dir: &Path, settings: &Settings) -> Result<(), String> {
    let server = if settings.server.trim().is_empty() {
        String::new()
    } else {
        validate_endpoint(settings.server.trim())
            .map_err(|error| error.to_string())?
            .origin()
            .ascii_serialization()
    };
    let text = serde_json::to_string_pretty(&Settings {
        server,
        theme: settings.theme.clone(),
        pins: settings
            .pins
            .as_ref()
            .map(|pins| sanitize_pins(pins.clone()))
            .filter(|pins| !pins.is_empty()),
        prefs: settings.prefs.clone().map(UiPrefs::sanitized),
        sign_in_timeout_secs: sanitize_timeout(settings.sign_in_timeout_secs),
        session_expires_at: settings.session_expires_at.filter(|at| *at > 0),
    })
    .map_err(|_| "Could not encode settings.".to_owned())?;
    fs::create_dir_all(dir).map_err(|_| "Could not create the settings directory.".to_owned())?;
    let temp = dir.join(TEMP_SETTINGS_FILE);
    fs::write(&temp, text).map_err(|_| "Could not write settings.".to_owned())?;
    fs::rename(&temp, dir.join(SETTINGS_FILE)).map_err(|_| {
        let _ = fs::remove_file(&temp);
        "Could not replace settings.".to_owned()
    })
}

const CLAUDE_AGENT_FILE: &str = "claude_agent_bots.json";
const TEMP_CLAUDE_AGENT_FILE: &str = "claude_agent_bots.json.tmp";

/// Device-local Claude Code (ACP) toggle and preferred folder per bot.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default)]
pub struct ClaudeAgentPrefs {
    pub bots: std::collections::BTreeSet<String>,
    pub folders: std::collections::BTreeMap<String, String>,
}

impl ClaudeAgentPrefs {
    pub fn sanitized(self) -> Self {
        Self {
            bots: self
                .bots
                .into_iter()
                .filter(|bot| valid_speaker(bot))
                .take(64)
                .collect(),
            folders: self
                .folders
                .into_iter()
                .filter(|(bot, folder)| valid_speaker(bot) && valid_id(folder))
                .take(64)
                .collect(),
        }
    }
}

pub fn load_claude_agent() -> ClaudeAgentPrefs {
    settings_dir()
        .map(|dir| load_claude_agent_from(&dir))
        .unwrap_or_default()
}

pub fn load_claude_agent_from(dir: &Path) -> ClaudeAgentPrefs {
    let Ok(text) = fs::read_to_string(dir.join(CLAUDE_AGENT_FILE)) else {
        return ClaudeAgentPrefs::default();
    };
    serde_json::from_str::<ClaudeAgentPrefs>(&text)
        .map(ClaudeAgentPrefs::sanitized)
        .unwrap_or_default()
}

pub fn save_claude_agent(prefs: &ClaudeAgentPrefs) -> Result<(), String> {
    let dir = settings_dir()
        .ok_or_else(|| "No application settings directory is available.".to_owned())?;
    save_claude_agent_to(&dir, prefs)
}

pub fn save_claude_agent_to(dir: &Path, prefs: &ClaudeAgentPrefs) -> Result<(), String> {
    let clean = prefs.clone().sanitized();
    let text = serde_json::to_string_pretty(&clean)
        .map_err(|_| "Could not encode Claude Agent preferences.".to_owned())?;
    fs::create_dir_all(dir).map_err(|_| "Could not create the settings directory.".to_owned())?;
    let temp = dir.join(TEMP_CLAUDE_AGENT_FILE);
    fs::write(&temp, text).map_err(|_| "Could not write Claude Agent preferences.".to_owned())?;
    fs::rename(&temp, dir.join(CLAUDE_AGENT_FILE)).map_err(|_| {
        let _ = fs::remove_file(&temp);
        "Could not replace Claude Agent preferences.".to_owned()
    })
}

/// Load the stored session token from the platform credential store.
pub fn load_token() -> Option<SecretString> {
    stored_token()
}

/// Persist the session token in the platform credential store.
pub fn save_token(token: &str) -> Result<(), String> {
    if !valid_token(token) {
        return Err(
            "The token must contain 32–512 visible ASCII characters, without spaces.".to_owned(),
        );
    }
    store_token(token)
}

/// Remove the stored session token. Missing entries are not an error.
pub fn forget_token() -> Result<(), String> {
    delete_token()
}

/// Store a session token together with the expiry the server reported. `None`
/// means the expiry is unknown (a token typed in by hand), so none is kept.
pub fn save_session(token: &str, expires_at: Option<u64>) -> Result<(), String> {
    save_session_in(settings_dir().as_deref(), token, expires_at)
}

/// Load the stored session token for a session that is still running at `now`
/// (Unix seconds). A token whose recorded expiry has passed is deleted and not
/// returned, so a stale session never reconnects on its own.
pub fn load_session(now: u64) -> Option<SecretString> {
    load_session_in(settings_dir().as_deref(), now)
}

/// Remove the stored token and its recorded expiry.
pub fn forget_session() -> Result<(), String> {
    let cleared = forget_token();
    if let Some(dir) = settings_dir() {
        // A failed settings write leaves only a stale date with no token behind it.
        let _ = clear_session_expiry_in(&dir);
    }
    cleared
}

fn save_session_in(dir: Option<&Path>, token: &str, expires_at: Option<u64>) -> Result<(), String> {
    save_token(token)?;
    match dir {
        Some(dir) => write_session_expiry(dir, expires_at),
        None => Ok(()),
    }
}

fn load_session_in(dir: Option<&Path>, now: u64) -> Option<SecretString> {
    if let Some(dir) = dir {
        let expired = load_settings_from(dir)
            .session_expires_at
            .is_some_and(|at| now >= at);
        if expired {
            let _ = forget_token();
            let _ = clear_session_expiry_in(dir);
            return None;
        }
    }
    load_token()
}

/// Drop a recorded expiry. Writes only when one is stored, so a device with no
/// saved expiry never has its settings file rewritten.
fn clear_session_expiry_in(dir: &Path) -> Result<(), String> {
    if load_settings_from(dir).session_expires_at.is_none() {
        return Ok(());
    }
    write_session_expiry(dir, None)
}

fn write_session_expiry(dir: &Path, expires_at: Option<u64>) -> Result<(), String> {
    let mut settings = load_settings_from(dir);
    settings.session_expires_at = expires_at.filter(|at| *at > 0);
    save_settings_to(dir, &settings)
}

/// Server origin to prefill when no saved settings exist.
pub fn prefill_server(settings: &Settings) -> String {
    if validate_endpoint(&settings.server).is_ok() {
        settings.server.clone()
    } else {
        default_server_url()
    }
}

#[cfg(all(windows, not(test)))]
fn stored_token() -> Option<SecretString> {
    let entry = keyring::Entry::new(CREDENTIAL_SERVICE, CREDENTIAL_ACCOUNT).ok()?;
    match entry.get_password() {
        Ok(mut value) => {
            if valid_token(&value) {
                Some(SecretString::new(value))
            } else {
                value.zeroize();
                None
            }
        }
        // NoEntry (and inaccessible stores) behave like an absent credential.
        Err(_) => None,
    }
}

#[cfg(all(windows, not(test)))]
fn store_token(token: &str) -> Result<(), String> {
    keyring::Entry::new(CREDENTIAL_SERVICE, CREDENTIAL_ACCOUNT)
        .map_err(|_| credential_error())?
        .set_password(token)
        .map_err(|_| credential_error())
}

#[cfg(all(windows, not(test)))]
fn delete_token() -> Result<(), String> {
    let entry = keyring::Entry::new(CREDENTIAL_SERVICE, CREDENTIAL_ACCOUNT)
        .map_err(|_| credential_error())?;
    match entry.delete_credential() {
        Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
        Err(_) => Err(credential_error()),
    }
}

#[cfg(all(windows, not(test)))]
fn credential_error() -> String {
    "Windows Credential Manager is unavailable or refused the request.".to_owned()
}

#[cfg(any(not(windows), test))]
fn memory_token() -> &'static std::sync::Mutex<Option<String>> {
    static TOKEN: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);
    &TOKEN
}

#[cfg(any(not(windows), test))]
fn lock_memory_token() -> std::sync::MutexGuard<'static, Option<String>> {
    memory_token()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Test/WSL builds: process-local memory only. Never a file.
#[cfg(any(not(windows), test))]
fn stored_token() -> Option<SecretString> {
    let guard = lock_memory_token();
    guard
        .as_ref()
        .filter(|token| valid_token(token))
        .map(|token| SecretString::new(token.clone()))
}

#[cfg(any(not(windows), test))]
fn store_token(token: &str) -> Result<(), String> {
    let mut guard = lock_memory_token();
    if let Some(mut previous) = guard.replace(token.to_owned()) {
        previous.zeroize();
    }
    Ok(())
}

#[cfg(any(not(windows), test))]
fn delete_token() -> Result<(), String> {
    let mut guard = lock_memory_token();
    if let Some(mut previous) = guard.take() {
        previous.zeroize();
    }
    Ok(())
}

#[cfg(test)]
pub(crate) fn test_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;
    use secrecy::ExposeSecret;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "serabot-desktop-{name}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn settings_round_trip_keeps_only_the_server_origin() {
        let dir = temp_dir("settings-round-trip");
        assert_eq!(load_settings_from(&dir), Settings::default());

        save_settings_to(
            &dir,
            &Settings {
                server: "https://bot.example/".into(),
                theme: Some("light".into()),
                pins: Some(vec!["dir:analyst".into(), "room:review".into()]),
                prefs: None,
                sign_in_timeout_secs: Some(10),
                session_expires_at: None,
            },
        )
        .unwrap();
        assert_eq!(
            load_settings_from(&dir),
            Settings {
                server: "https://bot.example".into(),
                theme: Some("light".into()),
                pins: Some(vec!["dir:analyst".into(), "room:review".into()]),
                prefs: None,
                sign_in_timeout_secs: Some(60),
                session_expires_at: None,
            }
        );
        let text = fs::read_to_string(dir.join(SETTINGS_FILE)).unwrap();
        assert!(text.contains("https://bot.example"));
        assert!(text.contains("dir:analyst"));
        assert!(!text.contains("token"));

        save_settings_to(
            &dir,
            &Settings {
                server: "http://127.0.0.1:8787".into(),
                theme: None,
                pins: None,
                prefs: None,
                sign_in_timeout_secs: None,
                session_expires_at: None,
            },
        )
        .unwrap();
        assert_eq!(load_settings_from(&dir).server, "http://127.0.0.1:8787");
        assert_eq!(load_settings_from(&dir).pins, None);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn prefs_round_trip_and_unknown_values_fall_back() {
        let dir = temp_dir("settings-prefs");
        let prefs = UiPrefs {
            text_size: "large".into(),
            reduce_motion: true,
            notify_approvals: false,
            enter_sends: false,
            handwritten_notes: true,
            favorite_models: vec!["anthropic|claude-sonnet".into()],
            recent_models: vec!["openai|gpt".into()],
            library_view_mode: "grid".into(),
            ..UiPrefs::default()
        };
        save_settings_to(
            &dir,
            &Settings {
                server: String::new(),
                theme: Some("system".into()),
                pins: None,
                prefs: Some(prefs.clone()),
                sign_in_timeout_secs: None,
                session_expires_at: None,
            },
        )
        .unwrap();
        let loaded = load_settings_from(&dir);
        assert_eq!(loaded.theme.as_deref(), Some("system"));
        assert_eq!(loaded.prefs, Some(prefs));
        fs::write(
            dir.join(SETTINGS_FILE),
            r#"{"server":"","prefs":{"text_size":"huge","library_view_mode":"masonry"}}"#,
        )
        .unwrap();
        assert_eq!(load_settings_from(&dir).prefs, Some(UiPrefs::default()));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn pins_round_trip_sanitizes_duplicates_invalid_and_overflow() {
        let dir = temp_dir("settings-pins");
        save_settings_to(
            &dir,
            &Settings {
                server: String::new(),
                theme: None,
                pins: Some(vec![
                    "analyst".into(),
                    "dir:analyst".into(),
                    "analyst".into(),
                    "../escape".into(),
                    "bad id".into(),
                    "windows-owner".into(),
                    "room:review".into(),
                    "12345".into(),
                ]),
                prefs: None,
                sign_in_timeout_secs: None,
                session_expires_at: None,
            },
        )
        .unwrap();
        assert_eq!(
            load_settings_from(&dir).pins,
            Some(vec![
                "analyst".to_string(),
                "dir:analyst".to_string(),
                "windows-owner".to_string(),
                "room:review".to_string(),
                "12345".to_string(),
            ])
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn pin_ids_are_bot_slugs_or_conversation_ids() {
        assert!(valid_pin_id("analyst"));
        assert!(valid_pin_id("bot-2"));
        assert!(valid_pin_id("dir:analyst"));
        assert!(valid_pin_id("sec:finance"));
        assert!(valid_pin_id("grp:ops"));
        assert!(valid_pin_id("room:review"));
        assert!(valid_pin_id("windows-owner"));
        assert!(valid_pin_id("1234567890"));
        assert!(!valid_pin_id(""));
        assert!(!valid_pin_id("../etc"));
        assert!(!valid_pin_id("bad id"));
        assert!(!valid_pin_id("Main"));
        assert!(!valid_pin_id("unknown:thing"));
        assert!(!valid_pin_id(&"a".repeat(129)));
    }

    #[test]
    fn toggling_pins_dedups_caps_and_rejects_invalid_ids() {
        let mut pins = Vec::new();
        assert!(toggle_pin_in_list(&mut pins, "analyst"));
        assert_eq!(pins, vec!["analyst".to_string()]);
        // Toggling an already pinned id unpins it, so duplicates never appear.
        assert!(toggle_pin_in_list(&mut pins, "analyst"));
        assert!(pins.is_empty());
        assert!(toggle_pin_in_list(&mut pins, "analyst"));
        assert!(toggle_pin_in_list(&mut pins, "room:review"));
        assert_eq!(pins.len(), 2);
        assert!(!toggle_pin_in_list(&mut pins, "not a pin"));
        assert_eq!(pins.len(), 2, "invalid ids are a no-op");
        for index in 0..MAX_PINS - 2 {
            assert!(toggle_pin_in_list(&mut pins, &format!("bot-{index}")));
        }
        assert_eq!(pins.len(), MAX_PINS);
        assert!(!toggle_pin_in_list(&mut pins, "one-too-many"), "cap holds");
        assert!(
            toggle_pin_in_list(&mut pins, "analyst"),
            "removal still works at the cap"
        );
        assert_eq!(pins.len(), MAX_PINS - 1);
    }

    #[test]
    fn absent_and_malformed_settings_return_defaults() {
        let dir = temp_dir("settings-malformed");
        assert_eq!(load_settings_from(&dir), Settings::default());

        fs::write(dir.join(SETTINGS_FILE), "{not json").unwrap();
        assert_eq!(load_settings_from(&dir), Settings::default());

        fs::write(
            dir.join(SETTINGS_FILE),
            r#"{"server":"http://bot.example","token":"synthetic"}"#,
        )
        .unwrap();
        assert_eq!(load_settings_from(&dir), Settings::default());

        fs::write(dir.join(SETTINGS_FILE), r#"{"server":42}"#).unwrap();
        assert_eq!(load_settings_from(&dir), Settings::default());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn invalid_origins_are_rejected_and_not_persisted() {
        let dir = temp_dir("settings-invalid");
        assert!(
            save_settings_to(
                &dir,
                &Settings {
                    server: "http://bot.example".into(),
                    ..Default::default()
                }
            )
            .is_err()
        );
        assert!(
            save_settings_to(
                &dir,
                &Settings {
                    server: "https://user:secret@bot.example".into(),
                    ..Default::default()
                }
            )
            .is_err()
        );
        assert_eq!(load_settings_from(&dir), Settings::default());
        save_settings_to(&dir, &Settings::default()).unwrap();
        assert_eq!(load_settings_from(&dir), Settings::default());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn prefill_prefers_a_saved_origin_over_the_built_in_hint() {
        assert_eq!(
            prefill_server(&Settings {
                server: "https://owner.example".into(),
                ..Default::default()
            }),
            "https://owner.example"
        );
        let settings = Settings {
            server: "http://owner.example".into(),
            theme: None,
            pins: None,
            prefs: None,
            sign_in_timeout_secs: None,
            session_expires_at: None,
        };
        // Invalid saved origins fall back to the optional compiled hint.
        assert_eq!(prefill_server(&settings), default_server_url());
    }

    #[test]
    fn memory_token_store_round_trips_and_clears() {
        let _guard = test_lock();
        let token = "synthetic-desktop-token-000000000000";
        assert!(save_token("too-short").is_err());
        forget_token().unwrap();
        assert!(stored_token().is_none());
        save_token(token).unwrap();
        assert_eq!(stored_token().unwrap().expose_secret(), token);
        forget_token().unwrap();
        // Idempotent: clearing an absent credential succeeds.
        forget_token().unwrap();
        assert!(stored_token().is_none());
    }

    #[test]
    fn expired_session_is_rejected_and_cleared_on_load() {
        let _guard = test_lock();
        let dir = temp_dir("session-expired");
        let token = "synthetic-session-token-0000000000000000";
        save_session_in(Some(&dir), token, Some(1_000)).unwrap();
        assert_eq!(load_settings_from(&dir).session_expires_at, Some(1_000));

        // Still running before the recorded expiry.
        let loaded = load_session_in(Some(&dir), 999).unwrap();
        assert_eq!(loaded.expose_secret(), token);

        // At and after the recorded expiry: refused, deleted, and the date cleared.
        assert!(load_session_in(Some(&dir), 1_000).is_none());
        assert!(stored_token().is_none());
        assert_eq!(load_settings_from(&dir).session_expires_at, None);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn session_without_a_recorded_expiry_still_loads() {
        let _guard = test_lock();
        let dir = temp_dir("session-unknown-expiry");
        let token = "synthetic-session-token-1111111111111111";
        save_session_in(Some(&dir), token, None).unwrap();
        assert!(load_settings_from(&dir).session_expires_at.is_none());
        let loaded = load_session_in(Some(&dir), u64::MAX).unwrap();
        assert_eq!(loaded.expose_secret(), token);
        forget_token().unwrap();
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn manual_token_save_clears_a_stale_expiry() {
        let _guard = test_lock();
        let dir = temp_dir("session-manual-save");
        save_session_in(
            Some(&dir),
            "synthetic-first-token-2222222222222222",
            Some(5_000),
        )
        .unwrap();
        save_session_in(Some(&dir), "synthetic-second-token-333333333333333", None).unwrap();
        assert_eq!(load_settings_from(&dir).session_expires_at, None);
        // The new token is not refused as expired even though the old date is past.
        assert!(load_session_in(Some(&dir), 9_999).is_some());
        forget_token().unwrap();
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_zero_recorded_expiry_is_treated_as_unknown() {
        let dir = temp_dir("session-zero-expiry");
        fs::write(
            dir.join(SETTINGS_FILE),
            r#"{"server":"","session_expires_at":0}"#,
        )
        .unwrap();
        assert_eq!(load_settings_from(&dir).session_expires_at, None);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn credential_names_are_stable_and_not_tokens() {
        assert_eq!(CREDENTIAL_SERVICE, "SeraBotRune");
        assert_eq!(CREDENTIAL_ACCOUNT, "owner-api-token");
        assert!(!valid_token(CREDENTIAL_SERVICE));
    }

    #[test]
    fn claude_agent_prefs_round_trip_and_sanitizes_invalid_entries() {
        let dir = temp_dir("claude-agent-prefs");
        assert_eq!(load_claude_agent_from(&dir), ClaudeAgentPrefs::default());

        let mut prefs = ClaudeAgentPrefs::default();
        prefs.bots.insert("main".into());
        prefs.bots.insert("../bad".into());
        prefs.bots.insert("analyst".into());
        prefs.folders.insert("main".into(), "root-1".into());
        prefs.folders.insert("bad bot".into(), "root-2".into());
        save_claude_agent_to(&dir, &prefs).unwrap();

        let loaded = load_claude_agent_from(&dir);
        assert!(loaded.bots.contains("main"));
        assert!(loaded.bots.contains("analyst"));
        assert!(!loaded.bots.contains("../bad"));
        assert_eq!(
            loaded.folders.get("main").map(String::as_str),
            Some("root-1")
        );
        assert!(!loaded.folders.contains_key("bad bot"));
        fs::remove_dir_all(dir).unwrap();
    }
}
