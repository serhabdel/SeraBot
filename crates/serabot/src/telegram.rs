use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use secrecy::{ExposeSecret, SecretString};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;
use tracing::{error, info, warn};

use crate::audio::{AudioProviderState, audio_provider_state, save_telegram_audio_bytes};
use crate::error::{Result, SeraError};
use crate::gateway::Decision;
use crate::maker::ArtifactStore;
use crate::memory;
use crate::retry;
use crate::runtime::{ApprovalNotice, Notifier, Runtime};
use crate::store::{Store, UserStatus};
use crate::util::{sha256_hex, truncate_chars};

const MAX_MESSAGE_CHARS: usize = 3900;

/// Longest transcript the turn pipeline accepts as one owner message.
const MAX_TRANSCRIPT_CHARS: usize = 8000;

/// Owner-facing line: voice is off or the audio provider is not configured.
const AUDIO_UNAVAILABLE_MESSAGE: &str = "Voice notes are off — turn on audio in Settings (and store its provider key) to have them transcribed automatically.";

/// Owner-facing line: the Telegram attachment could not be downloaded.
const AUDIO_DOWNLOAD_FAILED_MESSAGE: &str =
    "I couldn't download that voice note — please send it again.";

/// Owner-facing line: the provider rejected the audio.
const AUDIO_PROVIDER_FAILED_MESSAGE: &str = "I couldn't transcribe that voice note — the audio provider is unavailable right now, so please try again or send it as text.";

/// Owner-facing line: the audio is larger than the transcription limit.
const AUDIO_TOO_LARGE_MESSAGE: &str =
    "That voice note is too large to transcribe — please send a shorter clip or type your message.";

/// Owner-facing line: the audio format is not supported.
const AUDIO_UNSUPPORTED_FORMAT_MESSAGE: &str = "That audio format can't be transcribed — please send a WAV, MP3, OGG, M4A, FLAC, or WebM file.";

/// Owner-facing line: the transcript was empty.
const AUDIO_EMPTY_MESSAGE: &str =
    "I couldn't hear anything in that voice note — please try again or type your message.";

/// Outcome of an owner voice/audio message.
enum OwnerAudioOutcome {
    /// The message carries no audio; the normal text path applies.
    NotAudio,
    /// Voice transcription is not available; one line explains how to enable it.
    Unavailable,
    /// The voice note was transcribed; the transcript is the owner's message.
    Transcribed { transcript: String },
    /// Transcription failed; one line explains what happened.
    Failed(&'static str),
}

/// Outcome of an owner file upload.
enum OwnerDocumentOutcome {
    /// The message carries no document; the normal text path applies.
    NotDocument,
    /// The file was written to the inbox at this relative path.
    Saved { relative: String },
    /// The upload was rejected; one line explains why.
    Failed(String),
}

#[derive(Clone)]
pub struct TelegramClient {
    http: reqwest::Client,
    base_url: String,
    token: SecretString,
    owner_user_id: i64,
    owner_chat_id: i64,
    /// Binding lookup for per-user routing (phase 4). `None` in unit tests
    /// that only exercise the HTTP shape; production always sets it, and
    /// notification routing fails closed without it.
    store: Option<Store>,
}

impl std::fmt::Debug for TelegramClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TelegramClient")
            .field("owner_user_id", &self.owner_user_id)
            .field("owner_chat_id", &self.owner_chat_id)
            .field("per_user_routing", &self.store.is_some())
            .finish()
    }
}

impl TelegramClient {
    pub fn new(token: impl Into<String>, owner_user_id: i64, owner_chat_id: i64) -> Result<Self> {
        let token = token.into();
        if token.is_empty()
            || token.len() > 200
            || !token.contains(':')
            || !token
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, ':' | '-' | '_'))
        {
            return Err(SeraError::Config("invalid Telegram bot token".into()));
        }
        if owner_user_id <= 0 || owner_chat_id == 0 {
            return Err(SeraError::Config(
                "Telegram owner user and chat ids are required".into(),
            ));
        }
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(45))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|error| telegram_http_error("HTTP client", error))?;
        Ok(Self {
            http,
            base_url: "https://api.telegram.org".into(),
            token: SecretString::new(token),
            owner_user_id,
            owner_chat_id,
            store: None,
        })
    }

    pub fn with_base_url(mut self, base_url: impl Into<String>) -> Self {
        self.base_url = base_url.into();
        self
    }

    /// Attach the store used to resolve per-user bindings. Production always
    /// sets it; without it, notification routing fails closed.
    pub fn with_store(mut self, store: Store) -> Self {
        self.store = Some(store);
        self
    }

    /// The chat id of the acting user's active binding. Fails closed when the
    /// user has not linked Telegram (never falls back to the owner chat).
    pub fn chat_for(&self, user_id: &str) -> Result<i64> {
        self.notification_chat(user_id)?.ok_or_else(|| {
            SeraError::InvalidState("this account has no linked Telegram chat".into())
        })
    }

    /// The acting user's chat for a *notification*: `None` when the account
    /// has no linked chat (other notifiers still deliver), an error when the
    /// client itself is misconfigured.
    fn notification_chat(&self, user_id: &str) -> Result<Option<i64>> {
        let store = self.store.as_ref().ok_or_else(|| {
            SeraError::InvalidState(
                "Telegram per-user routing is not configured on this client".into(),
            )
        })?;
        store.telegram_chat_for(user_id)
    }

    fn url(&self, method: &str) -> String {
        format!(
            "{}/bot{}/{}",
            self.base_url,
            self.token.expose_secret(),
            method
        )
    }

    pub async fn get_updates(&self, offset: i64, timeout_secs: u64) -> Result<Vec<Update>> {
        let response: TelegramResponse<Vec<Update>> = self
            .http
            .post(self.url("getUpdates"))
            .json(&json!({
                "offset": offset,
                "timeout": timeout_secs,
                "allowed_updates": ["message", "callback_query"],
            }))
            .send()
            .await
            .map_err(|error| telegram_http_error("getUpdates failed", error))?
            .json()
            .await
            .map_err(|error| telegram_http_error("getUpdates response", error))?;
        if !response.ok {
            return Err(telegram_rejected("getUpdates", response.description));
        }
        Ok(response.result.unwrap_or_default())
    }

    pub async fn register_commands(&self) -> Result<()> {
        let response: TelegramResponse<Value> = self
            .http
            .post(self.url("setMyCommands"))
            .json(&json!({ "commands": bot_commands() }))
            .send()
            .await
            .map_err(|error| telegram_http_error("setMyCommands failed", error))?
            .json()
            .await
            .map_err(|error| telegram_http_error("setMyCommands response", error))?;
        if !response.ok {
            return Err(telegram_rejected("setMyCommands", response.description));
        }
        Ok(())
    }

    pub async fn send_message(&self, chat_id: i64, text: &str) -> Result<()> {
        // 0.74.3: `:::hand` is desktop-only; Telegram gets the inner text.
        let text = strip_hand_fences(text);
        for part in split_message(&text) {
            let html = markdown_to_telegram_html(&part);
            match self.send_message_raw(chat_id, &html, Some("HTML")).await {
                Ok(()) => {}
                Err(error) => {
                    warn!(%error, "Telegram HTML send failed; retrying as plain text");
                    self.send_message_raw(chat_id, &part, None).await?;
                }
            }
        }
        Ok(())
    }

    async fn send_message_raw(
        &self,
        chat_id: i64,
        text: &str,
        parse_mode: Option<&str>,
    ) -> Result<()> {
        let mut body = json!({
            "chat_id": chat_id,
            "text": text,
            "disable_web_page_preview": true,
        });
        if let Some(mode) = parse_mode {
            body["parse_mode"] = json!(mode);
        }
        // sendMessage is not idempotent, so only a 429 is retried: Telegram refused
        // the message, so it was not sent. The wait is Telegram's `retry_after`.
        let mut attempt: u32 = 0;
        let response: TelegramResponse<Value> = loop {
            let response = self
                .http
                .post(self.url("sendMessage"))
                .json(&body)
                .send()
                .await
                .map_err(|error| telegram_http_error("sendMessage failed", error))?;
            if response.status().as_u16() == 429 && attempt + 1 < retry::MAX_ATTEMPTS {
                let header_hint = retry::retry_after(response.headers());
                let parsed: Option<TelegramResponse<Value>> = response.json().await.ok();
                let body_hint = parsed
                    .and_then(|parsed| parsed.parameters)
                    .and_then(|parameters| parameters.retry_after)
                    .map(|seconds| Duration::from_secs(seconds).min(retry::MAX_RETRY_AFTER));
                let hint = match (header_hint, body_hint) {
                    (Some(a), Some(b)) => Some(a.max(b)),
                    (a, b) => a.or(b),
                };
                tokio::time::sleep(retry::delay(Duration::from_millis(500), attempt, hint)).await;
                attempt += 1;
                continue;
            }
            break response
                .json()
                .await
                .map_err(|error| telegram_http_error("sendMessage response", error))?;
        };
        if !response.ok {
            return Err(telegram_rejected("sendMessage", response.description));
        }
        Ok(())
    }

    pub async fn send_approval(&self, chat_id: i64, notice: &ApprovalNotice) -> Result<()> {
        let action = &notice.action;
        let approval = &notice.approval;
        let mut text = String::new();
        text.push_str("Approval required\n\n");
        text.push_str(&approval.summary);
        text.push_str("\n\nTool: ");
        text.push_str(&approval.tool);
        if let Some(destination) = &action.destination {
            text.push_str("\nDestination: ");
            text.push_str(destination);
        }
        if let Some(hash) = &action.artifact_hash {
            text.push_str("\nArtifact SHA-256: ");
            text.push_str(&hash.chars().take(16).collect::<String>());
            text.push_str("...");
        }
        text.push_str(&format!(
            "\nExpires: {}",
            approval.expires_at.format("%Y-%m-%d %H:%M UTC")
        ));
        text.push_str(
            "\n\nOnce = this exact payload only. Always = revocable grant for this exact payload.",
        );

        let keyboard = json!({
            "inline_keyboard": [[
                {"text": "Approve once", "callback_data": format!("ap:once:{}", approval.id)},
                {"text": "Always allow", "callback_data": format!("ap:always:{}", approval.id)},
                {"text": "Deny", "callback_data": format!("ap:deny:{}", approval.id)}
            ]]
        });
        // A long approval (text a bot wants to type on the PC) is split, with
        // the buttons under the last part, so all of it can be read first.
        let mut parts = split_message(&text);
        let text = parts.pop().unwrap_or_default();
        for part in parts {
            self.send_message_raw(chat_id, &part, None).await?;
        }
        let response: TelegramResponse<Value> = self
            .http
            .post(self.url("sendMessage"))
            .json(&json!({
                "chat_id": chat_id,
                "text": text,
                "reply_markup": keyboard,
                "disable_web_page_preview": true,
            }))
            .send()
            .await
            .map_err(|error| telegram_http_error("approval send failed", error))?
            .json()
            .await
            .map_err(|error| telegram_http_error("approval response", error))?;
        if !response.ok {
            return Err(telegram_rejected("approval", response.description));
        }
        Ok(())
    }

    pub async fn answer_callback(&self, callback_id: &str, text: &str) -> Result<()> {
        let _: TelegramResponse<Value> = self
            .http
            .post(self.url("answerCallbackQuery"))
            .json(&json!({
                "callback_query_id": callback_id,
                "text": text,
                "show_alert": false,
            }))
            .send()
            .await
            .map_err(|error| telegram_http_error("callback answer failed", error))?
            .json()
            .await
            .map_err(|error| telegram_http_error("callback response", error))?;
        Ok(())
    }

    pub async fn edit_approval_resolved(
        &self,
        chat_id: i64,
        message_id: i64,
        approval: &crate::domain::Approval,
        label: &str,
    ) -> Result<()> {
        let text = format!(
            "Approval {label}\n\n{}\n\nTool: {}\nStatus: {}",
            truncate_chars(&approval.summary, 3000),
            approval.tool,
            approval.state
        );
        let response: TelegramResponse<Value> = self
            .http
            .post(self.url("editMessageText"))
            .json(&json!({
                "chat_id": chat_id,
                "message_id": message_id,
                "text": text,
                "reply_markup": {"inline_keyboard": []},
                "disable_web_page_preview": true,
            }))
            .send()
            .await
            .map_err(|error| telegram_http_error("edit approval message failed", error))?
            .json()
            .await
            .map_err(|error| telegram_http_error("edit approval response", error))?;
        if !response.ok {
            return Err(telegram_rejected("editMessageText", response.description));
        }
        Ok(())
    }

    pub async fn download_attachment(&self, file_id: &str, max_bytes: u64) -> Result<Vec<u8>> {
        if file_id.is_empty() || file_id.len() > 256 {
            return Err(SeraError::Validation("invalid Telegram file id".into()));
        }
        let response: TelegramResponse<TelegramFile> = self
            .http
            .post(self.url("getFile"))
            .json(&json!({"file_id": file_id}))
            .send()
            .await
            .map_err(|error| telegram_http_error("getFile failed", error))?
            .json()
            .await
            .map_err(|error| telegram_http_error("getFile response", error))?;
        if !response.ok {
            return Err(telegram_rejected("getFile", response.description));
        }
        let file = response
            .result
            .ok_or_else(|| SeraError::External("Telegram getFile returned no file".into()))?;
        if let Some(size) = file.file_size
            && (size <= 0 || size as u64 > max_bytes)
        {
            return Err(SeraError::Validation(format!(
                "Telegram file exceeds configured limit of {max_bytes} bytes"
            )));
        }
        let file_path = file
            .file_path
            .filter(|path| !path.is_empty() && path.len() <= 512)
            .ok_or_else(|| SeraError::External("Telegram file path is unavailable".into()))?;
        if file_path.contains("..") || file_path.starts_with('/') {
            return Err(SeraError::External(
                "Telegram returned an invalid file path".into(),
            ));
        }
        let url = format!(
            "{}/file/bot{}/{}",
            self.base_url,
            self.token.expose_secret(),
            file_path
        );
        let response = self
            .http
            .get(&url)
            .send()
            .await
            .map_err(|error| telegram_http_error("file download failed", error))?;
        if !response.status().is_success() {
            return Err(SeraError::External(format!(
                "Telegram file download failed with status {}",
                response.status().as_u16()
            )));
        }
        let bytes = response
            .bytes()
            .await
            .map_err(|error| telegram_http_error("file read failed", error))?;
        if bytes.len() as u64 > max_bytes {
            return Err(SeraError::Validation(format!(
                "Telegram file exceeds configured limit of {max_bytes} bytes"
            )));
        }
        Ok(bytes.to_vec())
    }

    pub async fn send_document(
        &self,
        chat_id: i64,
        filename: &str,
        bytes: Vec<u8>,
        caption: &str,
    ) -> Result<()> {
        // 0.74.3: a caption can carry reply text; strip its fences too.
        let caption = strip_hand_fences(caption);
        let safe_name: String = filename
            .chars()
            .filter(|c| !c.is_control() && !matches!(c, '/' | '\\'))
            .take(180)
            .collect();
        let part = reqwest::multipart::Part::bytes(bytes)
            .file_name(if safe_name.is_empty() {
                "artifact.pdf".into()
            } else {
                safe_name.clone()
            })
            .mime_str(crate::util::mime_for_filename(&safe_name))
            .map_err(|error| telegram_http_error("sendDocument mime", error))?;
        let form = reqwest::multipart::Form::new()
            .text("chat_id", chat_id.to_string())
            .text("caption", caption.chars().take(1000).collect::<String>())
            .part("document", part);
        let response: TelegramResponse<Value> = self
            .http
            .post(self.url("sendDocument"))
            .multipart(form)
            .send()
            .await
            .map_err(|error| telegram_http_error("sendDocument failed", error))?
            .json()
            .await
            .map_err(|error| telegram_http_error("sendDocument response", error))?;
        if !response.ok {
            return Err(telegram_rejected("sendDocument", response.description));
        }
        Ok(())
    }

    /// Send mp3 bytes as a Telegram voice note.
    ///
    /// `sendVoice` is the voice-note surface (a waveform bubble the client can
    /// play inline), which is what "reply with voice" means to the owner. The
    /// caption carries the reply text, capped at Telegram's 1024-character
    /// caption limit; the full text is already in the conversation history.
    pub async fn send_voice_note(&self, chat_id: i64, audio: &[u8], caption: &str) -> Result<()> {
        // 0.74.3: the caption carries the reply text; strip its fences too.
        let caption = strip_hand_fences(caption);
        if audio.is_empty() {
            return Err(SeraError::Validation("voice note is empty".into()));
        }
        let part = reqwest::multipart::Part::bytes(audio.to_vec())
            .file_name("reply.mp3")
            .mime_str("audio/mpeg")
            .map_err(|error| telegram_http_error("sendVoice mime", error))?;
        let form = reqwest::multipart::Form::new()
            .text("chat_id", chat_id.to_string())
            .text("caption", caption.chars().take(1000).collect::<String>())
            .part("voice", part);
        let response: TelegramResponse<Value> = self
            .http
            .post(self.url("sendVoice"))
            .multipart(form)
            .send()
            .await
            .map_err(|error| telegram_http_error("sendVoice failed", error))?
            .json()
            .await
            .map_err(|error| telegram_http_error("sendVoice response", error))?;
        if !response.ok {
            return Err(telegram_rejected("sendVoice", response.description));
        }
        Ok(())
    }

    pub async fn run_polling(
        self: Arc<Self>,
        runtime: Runtime,
        store: Store,
        artifacts: Option<Arc<ArtifactStore>>,
        shutdown: CancellationToken,
    ) {
        let mut offset = store
            .kv_get("telegram_offset")
            .ok()
            .flatten()
            .and_then(|value| value.parse::<i64>().ok())
            .unwrap_or(0);
        // The configured owner pair becomes the admin's binding once. Every
        // other chat must link itself with a code from the console.
        if let Err(error) = self.bootstrap_admin_binding(&store) {
            error!(%error, "cannot establish the admin Telegram binding");
        }
        info!("Telegram polling started");
        if let Err(error) = self.register_commands().await {
            warn!(%error, "Telegram command menu registration failed");
        } else {
            info!("Telegram command menu registered");
        }
        loop {
            if shutdown.is_cancelled() {
                break;
            }
            match self.get_updates(offset, 25).await {
                Ok(updates) => {
                    for update in updates {
                        let next = update.update_id + 1;
                        if next > offset {
                            offset = next;
                            if let Err(error) = store.kv_set("telegram_offset", &offset.to_string())
                            {
                                error!(%error, "failed to persist Telegram offset");
                            }
                        }
                        let chat_id = update_chat_id(&update);
                        if let Err(error) = self
                            .handle_update(&runtime, &store, artifacts.as_deref(), update)
                            .await
                        {
                            warn!(%error, "Telegram update failed");
                            if let Some(chat_id) = chat_id {
                                let _ = self
                                    .send_message(
                                        chat_id,
                                        "This request could not be processed. See the audit log.",
                                    )
                                    .await;
                            }
                        }
                    }
                }
                Err(error) => {
                    warn!(%error, "Telegram polling failed");
                    tokio::time::sleep(Duration::from_secs(5)).await;
                }
            }
        }
        info!("Telegram polling stopped");
    }

    /// Bind the configured owner pair to the admin account, once.
    ///
    /// Idempotent: nothing happens when the pair is already bound or the
    /// admin already has a (possibly different) binding. The operator's
    /// existing chat keeps working without re-linking.
    pub fn bootstrap_admin_binding(&self, store: &Store) -> Result<()> {
        let admin = store.admin_user_id()?;
        if store
            .telegram_binding(self.owner_user_id, self.owner_chat_id)?
            .is_some()
        {
            return Ok(());
        }
        if store.telegram_binding_for_user(&admin)?.is_some() {
            return Ok(());
        }
        store.link_telegram(&admin, self.owner_user_id, self.owner_chat_id)?;
        store.record_audit(
            &admin,
            "telegram.bootstrap_linked",
            None,
            None,
            None,
            None,
            None,
            Some(&json!({"source": "configured_owner_pair"})),
        )?;
        Ok(())
    }

    /// Consume a linking code and bind this chat to its user.
    async fn link_chat(
        &self,
        store: &Store,
        telegram_user_id: i64,
        chat_id: i64,
        code: &str,
    ) -> Result<()> {
        let valid = code.len() == 64 && code.bytes().all(|byte| byte.is_ascii_hexdigit());
        let user_id = if valid {
            store.take_telegram_link_code(&sha256_hex(code.to_ascii_lowercase()))?
        } else {
            None
        };
        let Some(user_id) = user_id else {
            self.send_message(chat_id, "That linking code is invalid or expired.")
                .await?;
            return Ok(());
        };
        match store.link_telegram(&user_id, telegram_user_id, chat_id) {
            Ok(_) => {
                store.record_audit(
                    &user_id,
                    "telegram.linked",
                    None,
                    None,
                    None,
                    None,
                    None,
                    Some(&json!({})),
                )?;
                self.send_message(
                    chat_id,
                    "Telegram linked. Messages from this chat now act as your SeraBot account.",
                )
                .await?;
            }
            Err(error) => {
                warn!(%error, "Telegram linking failed");
                self.send_message(
                    chat_id,
                    "This chat could not be linked. Ask the admin for help.",
                )
                .await?;
            }
        }
        Ok(())
    }

    /// Handle an owner voice/audio message: save the original in the inbox,
    /// transcribe it, and report the outcome with one owner-facing line.
    async fn handle_owner_audio(
        &self,
        runtime: &Runtime,
        store: &Store,
        user_id: &str,
        message: &TelegramMessage,
    ) -> Result<OwnerAudioOutcome> {
        let config = runtime.config();
        if message.voice.is_none() && message.audio.is_none() {
            return Ok(OwnerAudioOutcome::NotAudio);
        }
        if !config.audio.telegram_intake {
            return Ok(OwnerAudioOutcome::Unavailable);
        }
        // 0.64: the member's own Mistral account works too when the server
        // has no audio provider.
        if !crate::audio::user_can_transcribe(config, store, user_id) {
            if let AudioProviderState::Unavailable(reason) = audio_provider_state(config) {
                warn!(reason = %reason, "owner voice transcription is not configured");
            }
            return Ok(OwnerAudioOutcome::Unavailable);
        }
        let attachment = message
            .voice
            .as_ref()
            .or(message.audio.as_ref())
            .expect("voice or audio present");
        let max_bytes = config.audio.telegram_max_bytes;
        let bytes = match self
            .download_attachment(&attachment.file_id, max_bytes)
            .await
        {
            Ok(bytes) => bytes,
            Err(error) => {
                warn!(%error, "owner audio download failed");
                return Ok(OwnerAudioOutcome::Failed(AUDIO_DOWNLOAD_FAILED_MESSAGE));
            }
        };
        let extension = if message.voice.is_some() {
            "ogg".into()
        } else {
            attachment
                .file_name
                .as_deref()
                .and_then(|name| name.rsplit('.').next())
                .unwrap_or("mpeg")
                .to_ascii_lowercase()
        };
        match save_telegram_audio_bytes(
            config,
            user_id,
            message.message_id,
            &extension,
            &bytes,
            max_bytes,
        ) {
            Ok(report) => {
                store.record_audit(
                    user_id,
                    "audio.telegram_intake",
                    Some(&report.relative_path),
                    None,
                    None,
                    Some(&report.sha256),
                    None,
                    Some(&json!({"bytes": report.bytes})),
                )?;
            }
            Err(error) => {
                warn!(%error, "owner audio could not be stored in the inbox");
            }
        }
        let filename = format!("{}.{extension}", message.message_id);
        match crate::audio::transcribe_audio_bytes_for_user(
            config, store, user_id, &bytes, &filename,
        )
        .await
        {
            Ok(transcript) => {
                let transcript = transcript.trim();
                if transcript.is_empty() {
                    return Ok(OwnerAudioOutcome::Failed(AUDIO_EMPTY_MESSAGE));
                }
                Ok(OwnerAudioOutcome::Transcribed {
                    transcript: truncate_chars(transcript, MAX_TRANSCRIPT_CHARS),
                })
            }
            Err(error) => {
                // The transcript is owner content and never reaches the logs.
                warn!(%error, "owner voice transcription failed");
                Ok(OwnerAudioOutcome::Failed(audio_failure_line(&error)))
            }
        }
    }

    /// Resolve the acting user for a Telegram (user, chat) pair.
    ///
    /// An unbound pair, a revoked binding, an unknown account, and a disabled
    /// account all yield `None` — the message is ignored exactly like a
    /// non-owner chat in the single-operator build.
    fn bound_user(
        &self,
        store: &Store,
        telegram_user_id: i64,
        chat_id: i64,
    ) -> Result<Option<String>> {
        let Some(binding) = store.telegram_binding(telegram_user_id, chat_id)? else {
            return Ok(None);
        };
        match store.get_user(&binding.user_id)? {
            Some(user) if user.status == UserStatus::Active => Ok(Some(user.id)),
            Some(_) => {
                warn!("ignored Telegram message from a disabled account");
                Ok(None)
            }
            None => Ok(None),
        }
    }

    /// Save an uploaded file into the acting user's inbox.
    ///
    /// Telegram caps bot downloads at 20 MB, so the effective limit is the
    /// smaller of the configured document cap and that ceiling. Each user has
    /// their own subdirectory under `documents.watch_dir` (named by user id), so
    /// one user's upload is never indexed into another user's documents. The
    /// file lands where the document tools already read, so `docx_import`,
    /// `xlsx_import`, `pptx_import`, `pdf_*`, and `document_index` can use it.
    async fn handle_owner_document(
        &self,
        runtime: &Runtime,
        store: &Store,
        user_id: &str,
        message: &TelegramMessage,
    ) -> Result<OwnerDocumentOutcome> {
        let Some(document) = message.document.as_ref() else {
            return Ok(OwnerDocumentOutcome::NotDocument);
        };
        let config = runtime.config();
        const TELEGRAM_MAX_DOWNLOAD_BYTES: u64 = 20 * 1024 * 1024;
        let max_bytes = config.documents.max_bytes.min(TELEGRAM_MAX_DOWNLOAD_BYTES);
        let name = document.file_name.as_deref().unwrap_or("upload.bin");
        let extension = name
            .rsplit('.')
            .next()
            .unwrap_or_default()
            .to_ascii_lowercase();
        const ALLOWED: [&str; 8] = [
            "docx", "xlsx", "pptx", "pdf", "csv", "txt", "md", "markdown",
        ];
        if !ALLOWED.contains(&extension.as_str()) {
            return Ok(OwnerDocumentOutcome::Failed(format!(
                "I can't take a .{extension} file. Send a DOCX, XLSX, PPTX, PDF, CSV, TXT, or \
                 Markdown file."
            )));
        }
        if let Some(size) = document.file_size
            && (size <= 0 || size as u64 > max_bytes)
        {
            return Ok(OwnerDocumentOutcome::Failed(format!(
                "That file is larger than the {max_bytes} byte upload limit."
            )));
        }
        let bytes = match self.download_attachment(&document.file_id, max_bytes).await {
            Ok(bytes) => bytes,
            Err(error) => {
                warn!(%error, "owner document download failed");
                return Ok(OwnerDocumentOutcome::Failed(
                    "I couldn't download that file - please send it again.".into(),
                ));
            }
        };
        let inbox = config
            .path(&config.documents.watch_dir)
            .join(user_scope_segment(user_id)?);
        std::fs::create_dir_all(&inbox)?;
        let safe = safe_upload_name(name);
        let target = unique_inbox_path(&inbox, &safe, message.message_id);
        std::fs::write(&target, &bytes)?;
        // The reply names the file the way the inbox tools take it: under the
        // owner's own directory.
        let name = target
            .file_name()
            .and_then(|value| value.to_str())
            .unwrap_or(&safe);
        let relative = format!("{user_id}/{name}");
        store.record_audit(
            user_id,
            "document.telegram_intake",
            Some(&relative),
            None,
            None,
            Some(&crate::util::sha256_hex(&bytes)),
            None,
            Some(&json!({"bytes": bytes.len()})),
        )?;
        Ok(OwnerDocumentOutcome::Saved { relative })
    }

    async fn handle_update(
        &self,
        runtime: &Runtime,
        store: &Store,
        artifacts: Option<&ArtifactStore>,
        update: Update,
    ) -> Result<()> {
        if !store.record_telegram_update(update.update_id)? {
            return Ok(());
        }
        if let Some(message) = update.message {
            let Some(from) = &message.from else {
                return Ok(());
            };
            let chat_id = message.chat.id;
            let Some(user_id) = self.bound_user(store, from.id, chat_id)? else {
                // Only the linking command is processed from an unbound chat.
                // Everything else is ignored without a reply, as before.
                if let Some(code) = start_code(message.text.as_deref()) {
                    self.link_chat(store, from.id, chat_id, code).await?;
                } else {
                    warn!("ignored Telegram message from an unbound chat");
                }
                return Ok(());
            };
            return self
                .handle_bound_message(runtime, store, &user_id, chat_id, artifacts, message)
                .await;
        }

        if let Some(callback) = update.callback_query {
            let Some(message) = &callback.message else {
                let _ = self.answer_callback(&callback.id, "Not authorized.").await;
                return Ok(());
            };
            let chat_id = message.chat.id;
            let Some(user_id) = self.bound_user(store, callback.from.id, chat_id)? else {
                let _ = self.answer_callback(&callback.id, "Not authorized.").await;
                return Ok(());
            };
            let data = callback.data.unwrap_or_default();
            let Some((decision, approval_id)) = parse_callback(&data) else {
                let _ = self.answer_callback(&callback.id, "Invalid action.").await;
                return Ok(());
            };
            match runtime
                .handle_approval(&user_id, approval_id, decision)
                .await
            {
                Ok(result) => {
                    let label = match result.approval.state.as_str() {
                        "denied" => "Denied",
                        _ => "Approved",
                    };
                    let _ = self.answer_callback(&callback.id, label).await;
                    if let Err(error) = self
                        .edit_approval_resolved(
                            chat_id,
                            message.message_id,
                            &result.approval,
                            label,
                        )
                        .await
                    {
                        warn!(%error, "approval message update failed");
                    }
                }
                Err(error) => {
                    warn!(%error, "approval callback failed");
                    let _ = self
                        .answer_callback(&callback.id, "Approval could not be applied.")
                        .await;
                }
            }
        }
        Ok(())
    }

    /// Handle one message from a bound chat as its user.
    #[allow(clippy::too_many_arguments)]
    async fn handle_bound_message(
        &self,
        runtime: &Runtime,
        store: &Store,
        user_id: &str,
        chat_id: i64,
        artifacts: Option<&ArtifactStore>,
        message: TelegramMessage,
    ) -> Result<()> {
        // The chat is its own conversation. Record its origin so replies and
        // approval prompts for it (and only it) are delivered back here.
        store.set_conversation_origin(user_id, &chat_id.to_string(), ORIGIN_TELEGRAM)?;
        match self
            .handle_owner_document(runtime, store, user_id, &message)
            .await?
        {
            OwnerDocumentOutcome::NotDocument => {}
            OwnerDocumentOutcome::Failed(line) => {
                self.send_message(chat_id, &line).await?;
                return Ok(());
            }
            OwnerDocumentOutcome::Saved { relative } => {
                let caption = message.caption.as_deref().unwrap_or("").trim();
                if caption.is_empty() {
                    self.send_message(
                        chat_id,
                        &format!(
                            "Saved `{relative}` to your inbox. Tell me what to do with it, or \
                             use /docx, /xlsx, /pptx, or /pdf."
                        ),
                    )
                    .await?;
                } else {
                    let prompt = format!("The owner uploaded `{relative}` to the inbox. {caption}");
                    runtime.submit_text(user_id, &chat_id.to_string(), &prompt, None)?;
                }
                return Ok(());
            }
        }
        match self
            .handle_owner_audio(runtime, store, user_id, &message)
            .await?
        {
            OwnerAudioOutcome::NotAudio => {}
            OwnerAudioOutcome::Unavailable => {
                self.send_message(chat_id, AUDIO_UNAVAILABLE_MESSAGE)
                    .await?;
                return Ok(());
            }
            OwnerAudioOutcome::Failed(line) => {
                self.send_message(chat_id, line).await?;
                return Ok(());
            }
            OwnerAudioOutcome::Transcribed { transcript, .. } => {
                // The transcript is the user's message in this chat, so the
                // normal turn pipeline answers it like any typed message. No
                // status line is sent for a successful transcription.
                store.note_inbound_voice(user_id, &chat_id.to_string(), true)?;
                runtime.submit_text(user_id, &chat_id.to_string(), &transcript, None)?;
                return Ok(());
            }
        }
        let text = message.text.unwrap_or_default();
        let text = text.trim();
        if text.is_empty() {
            let _ = self
                .send_message(
                    chat_id,
                    "Send a text message, or a voice note — voice notes are transcribed \
                     automatically when audio is enabled in Settings.",
                )
                .await;
            return Ok(());
        }
        if is_model_command(text) {
            runtime.refresh_model_catalogs(user_id).await?;
        }
        if let Some(reply) = model_command(runtime, user_id, &chat_id.to_string(), text)? {
            self.send_message(chat_id, &reply).await?;
            return Ok(());
        }
        match text {
            "/start" => {
                self.send_message(
                    chat_id,
                    "SeraBot ready. Use /ask <question>, /status, /approvals, or /revoke.\n\
                     All external actions require explicit approval.",
                )
                .await?;
            }
            "/voice" | "/text" | "/auto" => {
                let mode = match text {
                    "/voice" => "voice",
                    "/auto" => "auto",
                    _ => "text",
                };
                store.set_reply_mode(user_id, &chat_id.to_string(), mode)?;
                let reply = if mode != "text" {
                    match crate::audio::speech_provider_state(runtime.config()) {
                        crate::audio::AudioProviderState::Ready if mode == "auto" => {
                            "Voice replies when you send a voice note. Send /text for text only, /voice for always."
                                .to_string()
                        }
                        crate::audio::AudioProviderState::Ready => {
                            "Voice replies on. Send /text to go back to text, /auto to answer voice with voice.".to_string()
                        }
                        crate::audio::AudioProviderState::Unavailable(reason) => {
                            format!("Voice replies set, but they will fall back to text: {reason}")
                        }
                    }
                } else {
                    "Text replies on. Send /voice to switch to voice, or /auto to answer voice notes with voice.".to_string()
                };
                self.send_message(chat_id, &reply).await?;
            }
            "/status" => {
                let pending = store.pending_task_count(user_id)?;
                let approvals = store.list_pending_approvals(user_id, 20)?;
                let mut reply = format!(
                    "Pending tasks: {pending}\nPending approvals: {}\n",
                    approvals.len()
                );
                for approval in approvals {
                    reply.push_str(&format!(
                        "- {} [{}] expires {}\n",
                        approval.summary,
                        approval.id,
                        approval.expires_at.format("%Y-%m-%d %H:%M UTC")
                    ));
                }
                self.send_message(chat_id, &reply).await?;
            }
            "/approvals" => {
                let approvals = store.list_pending_approvals(user_id, 20)?;
                if approvals.is_empty() {
                    self.send_message(chat_id, "No pending approvals.").await?;
                } else {
                    for approval in approvals {
                        let action = store.get_action(user_id, &approval.action_id)?;
                        let notice = ApprovalNotice { approval, action };
                        self.send_approval(chat_id, &notice).await?;
                    }
                }
            }
            "/revoke" => {
                let count = store.revoke_grants(user_id)?;
                store.record_audit(
                    user_id,
                    "approval.grants_revoked",
                    None,
                    None,
                    None,
                    None,
                    None,
                    Some(&json!({"count": count})),
                )?;
                self.send_message(chat_id, &format!("Revoked {count} standing grant(s)."))
                    .await?;
            }
            _ if text == "/digest" || text.starts_with("/digest ") => {
                let reply = crate::digest::command_reply(
                    store,
                    user_id,
                    text.trim_start_matches("/digest"),
                    chrono::Utc::now(),
                )?;
                self.send_message(chat_id, &reply).await?;
            }
            "/help" => {
                self.send_message(
                    chat_id,
                    "/ask <question> — cited document Q&A\n\
                     /deck <brief> — Italian deck draft\n\
                     /xlsx <request> — spreadsheet analysis\n\
                     /timesheets <request> — timesheet analysis\n\
                     /brief — morning brief\n\
                     /digest [hours] — new items from your watched sources\n\
                     /status — queue and approvals\n\
                     /models — configured providers and models\n\
                     /providers — same allowlist grouped by provider\n\
                     /model auto — automatic approved model per bot\n\
                     /model <provider> <model> — select for this conversation\n\
                     /brief and /watch — on-demand brief or watch (also see [schedule])\n\
                     /approvals — resend pending approvals\n\
                     /approve_deck <sha256> — approve Italian deck content for French\n\
                     /revoke — revoke all standing grants\n\
                     Voice notes are transcribed automatically when audio is enabled in Settings",
                )
                .await?;
            }
            _ if text.starts_with("/approve-deck") || text.starts_with("/approve_deck") => {
                let hash = text
                    .trim_start_matches("/approve-deck")
                    .trim_start_matches("/approve_deck")
                    .trim();
                let Some(artifacts) = artifacts else {
                    self.send_message(chat_id, "Artifact store is unavailable.")
                        .await?;
                    return Ok(());
                };
                artifacts.approve(store, user_id, hash)?;
                self.send_message(chat_id, "Italian deck approved for French generation.")
                    .await?;
            }
            _ if text.starts_with("/remember") => {
                let content = text.trim_start_matches("/remember").trim();
                if content.is_empty() {
                    self.send_message(chat_id, "usage: /remember <fact>")
                        .await?;
                    return Ok(());
                }
                let memory = memory::add(store, user_id, "fact", content, "owner")?;
                store.record_audit(
                    user_id,
                    "memory.added",
                    None,
                    None,
                    None,
                    None,
                    None,
                    Some(&json!({"memory_id": memory.id})),
                )?;
                self.send_message(chat_id, &format!("Remembered as {}.", memory.id))
                    .await?;
            }
            "/memories" => {
                let memories = memory::list(store, user_id, 20)?;
                if memories.is_empty() {
                    self.send_message(chat_id, "No stored facts.").await?;
                } else {
                    let mut reply = String::from("Stored facts:\n");
                    for memory in memories {
                        reply.push_str(&format!(
                            "- [{}] {}\n",
                            memory.id,
                            memory.content.chars().take(300).collect::<String>()
                        ));
                    }
                    self.send_message(chat_id, &reply).await?;
                }
            }
            _ if text.starts_with("/forget") => {
                let id = text.trim_start_matches("/forget").trim();
                let deleted = memory::delete(store, user_id, id)?;
                store.record_audit(
                    user_id,
                    "memory.deleted",
                    None,
                    None,
                    None,
                    None,
                    None,
                    Some(&json!({"memory_id": id, "deleted": deleted})),
                )?;
                self.send_message(
                    chat_id,
                    if deleted {
                        "Fact deleted."
                    } else {
                        "No such fact."
                    },
                )
                .await?;
            }
            _ => {
                store.note_inbound_voice(user_id, &chat_id.to_string(), false)?;
                runtime.submit_text(user_id, &chat_id.to_string(), text, None)?;
            }
        }
        Ok(())
    }
}

/// The chat a Telegram update came from, for the best-effort error reply.
fn update_chat_id(update: &Update) -> Option<i64> {
    if let Some(message) = &update.message {
        return Some(message.chat.id);
    }
    update
        .callback_query
        .as_ref()
        .and_then(|callback| callback.message.as_ref())
        .map(|message| message.chat.id)
}

/// Parse `/start <code>` (also `/start@BotName <code>`). Anything else,
/// including a bare `/start`, is not a linking attempt.
fn start_code(text: Option<&str>) -> Option<&str> {
    let text = text?.trim();
    let mut parts = text.split_whitespace();
    let command = parts.next()?;
    if command.split('@').next()? != "/start" {
        return None;
    }
    let code = parts.next()?;
    if parts.next().is_some() {
        return None;
    }
    Some(code)
}

/// Conversation origin recorded for chats that started in Telegram.
pub const ORIGIN_TELEGRAM: &str = "telegram";

impl TelegramClient {
    /// The chat to deliver a message for `conversation_id` to, or `None` when
    /// it must not go to Telegram.
    ///
    /// A conversation row is delivered only when it originated in Telegram:
    /// conversations started in the app never reach Telegram. An id with no
    /// conversation row belongs to an explicit system notification (the
    /// startup alert, scheduled briefs and watches) and is delivered to the
    /// user's own linked chat.
    fn delivery_chat(&self, user_id: &str, conversation_id: &str) -> Result<Option<i64>> {
        let Some(chat_id) = self.notification_chat(user_id)? else {
            return Ok(None);
        };
        let store = self.store.as_ref().ok_or_else(|| {
            SeraError::InvalidState(
                "Telegram per-user routing is not configured on this client".into(),
            )
        })?;
        match store.conversation_origin(user_id, conversation_id)? {
            Some(origin) => Ok((origin == ORIGIN_TELEGRAM).then_some(chat_id)),
            // An id owned by another user is not a system notification.
            None if store.conversation_exists(conversation_id)? => Ok(None),
            None => Ok(Some(chat_id)),
        }
    }
}
#[async_trait]
impl Notifier for TelegramClient {
    async fn send_text(&self, user_id: &str, conversation_id: &str, text: &str) -> Result<()> {
        match self.delivery_chat(user_id, conversation_id)? {
            Some(chat_id) => self.send_message(chat_id, text).await,
            // Not a Telegram conversation or no linked chat: other notifiers
            // carry the message, and nothing is ever sent to another user's
            // chat.
            None => Ok(()),
        }
    }

    /// Send the reply as a Telegram voice note.
    ///
    /// The caption carries the text so the content is searchable and readable
    /// without playing the audio. A conversation that is not Telegram's, or an
    /// account with no linked chat, is a no-op exactly like `send_text`.
    async fn send_voice(
        &self,
        user_id: &str,
        conversation_id: &str,
        text: &str,
        audio: &[u8],
    ) -> Result<()> {
        match self.delivery_chat(user_id, conversation_id)? {
            Some(chat_id) => self.send_voice_note(chat_id, audio, text).await,
            None => Ok(()),
        }
    }

    async fn approval_requested(
        &self,
        user_id: &str,
        conversation_id: &str,
        notice: &ApprovalNotice,
    ) -> Result<()> {
        match self.delivery_chat(user_id, conversation_id)? {
            Some(chat_id) => self.send_approval(chat_id, notice).await,
            None => Ok(()),
        }
    }
}
#[derive(Debug, Deserialize)]
struct TelegramResponse<T> {
    ok: bool,
    result: Option<T>,
    description: Option<String>,
    #[serde(default)]
    parameters: Option<TelegramParameters>,
}

/// Extra fields Telegram sends with an error. A 429 carries `retry_after`.
#[derive(Debug, Default, Deserialize)]
struct TelegramParameters {
    retry_after: Option<u64>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Update {
    pub update_id: i64,
    pub message: Option<TelegramMessage>,
    pub callback_query: Option<CallbackQuery>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct TelegramMessage {
    pub message_id: i64,
    pub chat: Chat,
    pub from: Option<TelegramUser>,
    pub text: Option<String>,
    pub caption: Option<String>,
    pub voice: Option<TelegramAttachment>,
    pub audio: Option<TelegramAttachment>,
    pub document: Option<TelegramAttachment>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct TelegramAttachment {
    pub file_id: String,
    pub file_name: Option<String>,
    pub mime_type: Option<String>,
    pub file_size: Option<i64>,
}

#[derive(Debug, Deserialize)]
struct TelegramFile {
    file_path: Option<String>,
    file_size: Option<i64>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Chat {
    pub id: i64,
    #[serde(rename = "type")]
    pub kind: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct TelegramUser {
    pub id: i64,
    #[serde(default)]
    pub is_bot: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CallbackQuery {
    pub id: String,
    pub from: TelegramUser,
    pub data: Option<String>,
    pub message: Option<TelegramMessage>,
}

fn is_model_command(text: &str) -> bool {
    let command = text.split_whitespace().next().unwrap_or("");
    let command = command.split('@').next().unwrap_or(command);
    matches!(command, "/model" | "/models" | "/providers" | "/providors")
}

/// Map a transcription failure to one short owner-facing line. The line names
/// the cause, never a tool, an inbox path or a provider body.
fn audio_failure_line(error: &SeraError) -> &'static str {
    match error {
        SeraError::Validation(message) => {
            if message.contains("exceeds") {
                AUDIO_TOO_LARGE_MESSAGE
            } else if message.contains("unsupported") {
                AUDIO_UNSUPPORTED_FORMAT_MESSAGE
            } else {
                AUDIO_PROVIDER_FAILED_MESSAGE
            }
        }
        SeraError::Config(_) | SeraError::Forbidden(_) => AUDIO_UNAVAILABLE_MESSAGE,
        _ => AUDIO_PROVIDER_FAILED_MESSAGE,
    }
}

fn provider_state(provider: &crate::model_router::ProviderView) -> String {
    if !provider.data_egress_approved {
        return "data sharing not approved".into();
    }
    if !provider.catalog_fetch {
        return "approved".into();
    }
    if !provider.catalog_verified {
        return "approved, catalog unavailable".into();
    }
    if provider.models.is_empty() {
        return "approved, catalog verified, no allowlisted models matched".into();
    }
    "approved, catalog verified".into()
}

fn provider_catalog_reply(runtime: &Runtime, user_id: &str) -> Result<String> {
    let mut reply = String::from("Configured providers:\n");
    for provider in runtime.model_catalog(user_id)? {
        let state = provider_state(&provider);
        reply.push_str(&format!("\n{} ({state})\n", provider.id));
        for model in &provider.models {
            reply.push_str(&format!("  - {model}\n"));
        }
    }
    reply.push_str(
        "\n/model auto picks an approved model using bot defaults.\n\
         /model <provider> <model> selects for this conversation. \
         Future turns include this conversation's history; running turns keep their original selection.\n\
         /models lists the same allowlist as flat provider / model lines.",
    );
    runtime.scan_owner_output(user_id, &reply)?;
    Ok(reply)
}

fn model_command(
    runtime: &Runtime,
    user_id: &str,
    conversation_id: &str,
    text: &str,
) -> Result<Option<String>> {
    let parts: Vec<_> = text.split_whitespace().collect();
    let reply = match parts.as_slice() {
        ["/providers"] | ["/providors"] => provider_catalog_reply(runtime, user_id)?,
        ["/models"] => {
            let mut reply = String::from("Configured providers and models:\n");
            for entry in runtime.model_catalog_entries(user_id)? {
                let state = if entry.data_egress_approved {
                    "approved"
                } else {
                    "data sharing not approved"
                };
                reply.push_str(&format!("{} / {} ({state})\n", entry.provider, entry.model));
            }
            for provider in runtime.model_catalog(user_id)? {
                if provider.catalog_fetch && !provider.catalog_verified {
                    reply.push_str(&format!(
                        "{id}: catalog unavailable, so no models are advertised until refresh succeeds.\n",
                        id = provider.id
                    ));
                }
            }
            reply.push_str(
                "\n/model auto picks an approved model using bot defaults.\n\
                 /model <provider> <model> selects for this conversation. \
                 Future turns include this conversation's history; running turns keep their original selection.\n\
                 /providers groups the same list by provider.",
            );
            reply
        }
        ["/model"] => {
            let selection = runtime.model_selection(user_id, conversation_id, "main")?;
            if selection.is_auto_mode() {
                let effective =
                    runtime.effective_model_selection(user_id, conversation_id, "main")?;
                format!(
                    "Current selection: auto (resolves to {} / {})\nUse /models to list configured choices.",
                    effective.provider, effective.model
                )
            } else {
                format!(
                    "Current selection: {} / {}\nUse /models to list configured choices.",
                    selection.provider, selection.model
                )
            }
        }
        ["/model", "auto"] => match runtime.select_model(
            user_id,
            conversation_id,
            crate::model_router::ModelSelection::auto_mode(),
        ) {
            Ok(_) => {
                let effective =
                    runtime.effective_model_selection(user_id, conversation_id, "main")?;
                format!(
                    "Selected auto for future turns (currently {} / {}). Existing history will be sent to the resolved provider. Running turns are unchanged.",
                    effective.provider, effective.model
                )
            }
            Err(SeraError::Forbidden(_)) => {
                "No approved provider is configured for autoselect.".into()
            }
            Err(error) => return Err(error),
        },
        ["/model", provider, model] => {
            match runtime.select_model(
                user_id,
                conversation_id,
                crate::model_router::ModelSelection {
                    provider: (*provider).to_owned(),
                    model: (*model).to_owned(),
                    account: None,
                },
            ) {
                Ok(selection) => format!(
                    "Selected {} / {} for future turns in this conversation. Existing history will be sent to this provider. Running turns are unchanged.",
                    selection.provider, selection.model
                ),
                Err(
                    SeraError::Validation(_) | SeraError::NotFound(_) | SeraError::Rejected { .. },
                ) => "Unknown provider or model. Use /models to see configured choices.".into(),
                Err(error @ SeraError::Forbidden(_)) => {
                    if error.to_string().contains("catalog") {
                        "That model is not in the verified provider catalog.".into()
                    } else {
                        "This provider is not approved for data sharing. Configure approval on the server before selecting it.".into()
                    }
                }
                Err(SeraError::PolicyViolation) => "Selection blocked by content policy.".into(),
                Err(error) => return Err(error),
            }
        }
        ["/model", ..] | ["/models", ..] | ["/providers", ..] | ["/providors", ..] => {
            "Usage: /models, /providers, /model, /model auto, or /model <provider> <model>".into()
        }
        [command, ..]
            if command.starts_with("/model@")
                || command.starts_with("/models@")
                || command.starts_with("/providers@")
                || command.starts_with("/providors@") =>
        {
            "Use /model, /models, or /providers without an @username in the configured owner chat."
                .into()
        }
        _ => return Ok(None),
    };
    runtime.scan_owner_output(user_id, &reply)?;
    Ok(Some(reply))
}

fn bot_commands() -> Vec<Value> {
    // Bot API allows only [a-z0-9_]; keep names aligned with typed handlers.
    [
        ("start", "Wake SeraBot and show quick usage"),
        ("help", "List owner commands"),
        ("status", "Pending tasks and approvals"),
        ("approvals", "Resend pending approval prompts"),
        ("ask", "Cited document Q&A — /ask <question>"),
        ("deck", "Italian deck draft — /deck <brief>"),
        ("docx", "Word document — /docx <brief>"),
        ("pptx", "PowerPoint deck — /pptx <brief>"),
        ("pdf", "PDF work — /pdf <brief>"),
        ("xlsx", "Spreadsheet analysis — /xlsx <request>"),
        ("timesheets", "Timesheet analysis — /timesheets <request>"),
        ("brief", "Generate the morning brief"),
        ("digest", "New items from watched sources — /digest [hours]"),
        ("models", "List configured providers and models"),
        ("providers", "List models grouped by provider"),
        ("model", "Show or set provider/model for this chat"),
        ("voice", "Reply with voice notes in this chat"),
        ("text", "Reply with text in this chat"),
        ("remember", "Store a fact - /remember <fact>"),
        ("memories", "List stored facts"),
        ("forget", "Delete a fact — /forget <id>"),
        ("approve_deck", "Approve Italian deck for French"),
        ("revoke", "Revoke all standing grants"),
    ]
    .into_iter()
    .map(|(command, description)| json!({ "command": command, "description": description }))
    .collect()
}

/// The per-user inbox directory name: the user id itself.
///
/// Ids are generated by [`crate::domain::new_id`] (uuidv7), but this is the
/// boundary where a value becomes a path component, so it is validated rather
/// than trusted: only ASCII letters, digits, dash, and underscore survive, and
/// anything else is rejected so a crafted id can never escape the inbox root.
fn user_scope_segment(user_id: &str) -> Result<String> {
    let valid = !user_id.is_empty()
        && user_id.len() <= 128
        && user_id
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || matches!(character, '-' | '_'));
    if !valid {
        return Err(SeraError::Validation(
            "the account id is not a safe inbox directory name".into(),
        ));
    }
    Ok(user_id.to_owned())
}

/// A filename that is safe to join under the inbox: ASCII letters, digits,
/// dot, dash, and underscore only, at most 120 characters.
pub(crate) fn safe_upload_name(name: &str) -> String {
    let base = std::path::Path::new(name)
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or("upload");
    let cleaned: String = base
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() || matches!(character, '.' | '-' | '_') {
                character
            } else {
                '-'
            }
        })
        .collect();
    let cleaned = cleaned.trim_matches(['.', '-']).to_string();
    if cleaned.is_empty() {
        "upload".to_string()
    } else {
        cleaned.chars().take(120).collect()
    }
}

/// Keep an existing inbox file instead of overwriting it: a second upload of
/// `report.docx` becomes `report-<message_id>.docx`.
fn unique_inbox_path(inbox: &std::path::Path, name: &str, message_id: i64) -> std::path::PathBuf {
    let candidate = inbox.join(name);
    if !candidate.exists() {
        return candidate;
    }
    let path = std::path::Path::new(name);
    let stem = path
        .file_stem()
        .and_then(|value| value.to_str())
        .unwrap_or("upload");
    let alternative = match path.extension().and_then(|value| value.to_str()) {
        Some(extension) => format!("{stem}-{message_id}.{extension}"),
        None => format!("{stem}-{message_id}"),
    };
    inbox.join(alternative)
}

fn escape_html(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for character in text.chars() {
        match character {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(character),
        }
    }
    out
}

/// Convert common Markdown used by models into Telegram HTML.
/// Unknown markup is escaped so the API cannot be injected with raw tags.
fn markdown_to_telegram_html(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 32);
    let mut rest = text;
    let mut at_line_start = true;

    while !rest.is_empty() {
        if let Some(after_fence) = rest.strip_prefix("```")
            && let Some((raw_body, tail)) = after_fence.split_once("```")
        {
            let code = if let Some((_lang, code_part)) = raw_body.split_once('\n') {
                code_part
            } else {
                raw_body
            };
            let code = code.strip_suffix('\n').unwrap_or(code);
            out.push_str("<pre>");
            out.push_str(&escape_html(code));
            out.push_str("</pre>");
            rest = tail.strip_prefix('\n').unwrap_or(tail);
            at_line_start = true;
            continue;
        }

        if at_line_start {
            let line_end = rest.find('\n').unwrap_or(rest.len());
            let line = &rest[..line_end];
            let trimmed = line.trim();

            // Horizontal rule: ---, ***, ___
            if trimmed == "---" || trimmed == "***" || trimmed == "___" {
                out.push_str("──────────");
                if line_end < rest.len() {
                    out.push('\n');
                    rest = &rest[line_end + 1..];
                } else {
                    rest = "";
                }
                at_line_start = true;
                continue;
            }

            // Headings: 1..=6 '#' followed by space
            let line_trimmed = line.trim_start();
            let hash_count = line_trimmed.chars().take_while(|c| *c == '#').count();
            if (1..=6).contains(&hash_count)
                && line_trimmed.as_bytes().get(hash_count) == Some(&b' ')
            {
                let mut title = line_trimmed[hash_count..].trim();
                if let Some(stripped) = title.strip_prefix("**").and_then(|s| s.strip_suffix("**"))
                {
                    title = stripped.trim();
                }
                out.push_str("<b>");
                out.push_str(&markdown_to_telegram_html(title));
                out.push_str("</b>");
                if line_end < rest.len() {
                    out.push('\n');
                    rest = &rest[line_end + 1..];
                } else {
                    rest = "";
                }
                at_line_start = true;
                continue;
            }

            // Bullet lists: '- ' or '* ' (followed by space, not '**')
            let indent_len = line.chars().take_while(|c| *c == ' ').count();
            let after_indent = &line[indent_len..];
            if (after_indent.starts_with("- ") || after_indent.starts_with("* "))
                && !after_indent.starts_with("**")
            {
                out.push_str(&line[..indent_len]);
                out.push_str("• ");
                rest = &rest[indent_len + 2..];
                at_line_start = false;
                continue;
            }

            // Blockquotes: line starting with '> '
            if let Some(quote_content) = line.strip_prefix("> ") {
                out.push_str("<blockquote>");
                out.push_str(&markdown_to_telegram_html(quote_content));
                out.push_str("</blockquote>");
                if line_end < rest.len() {
                    out.push('\n');
                    rest = &rest[line_end + 1..];
                } else {
                    rest = "";
                }
                at_line_start = true;
                continue;
            }
        }

        // Inline code: `...`
        if rest.starts_with('`')
            && let Some(end) = rest[1..].find('`')
        {
            let code = &rest[1..1 + end];
            if !code.is_empty() && !code.contains('\n') {
                out.push_str("<code>");
                out.push_str(&escape_html(code));
                out.push_str("</code>");
                rest = &rest[2 + end..];
                at_line_start = false;
                continue;
            }
        }

        // Inline bold: **...**
        if rest.starts_with("**")
            && let Some(end) = rest[2..].find("**")
        {
            let inner = &rest[2..2 + end];
            if !inner.is_empty() && !inner.contains('\n') {
                out.push_str("<b>");
                out.push_str(&markdown_to_telegram_html(inner));
                out.push_str("</b>");
                rest = &rest[4 + end..];
                at_line_start = false;
                continue;
            }
        }

        // Inline italic: *...*
        if rest.starts_with('*') && !rest.starts_with("**") {
            let line_end = rest.find('\n').unwrap_or(rest.len());
            let line_slice = &rest[1..line_end];
            if let Some(first_char) = line_slice.chars().next()
                && !first_char.is_whitespace()
                && first_char != '*'
                && let Some(end) = line_slice.find('*')
            {
                let inner = &line_slice[..end];
                if !inner.is_empty() && !inner.ends_with(char::is_whitespace) {
                    out.push_str("<i>");
                    out.push_str(&markdown_to_telegram_html(inner));
                    out.push_str("</i>");
                    rest = &rest[2 + end..];
                    at_line_start = false;
                    continue;
                }
            }
        }

        // Links: [label](url)
        if rest.starts_with('[')
            && let Some((label, after_label)) = rest[1..].split_once("](")
            && let Some((url, after_url)) = after_label.split_once(')')
            && !label.is_empty()
            && (url.starts_with("https://") || url.starts_with("http://"))
            && !url
                .chars()
                .any(|c| c.is_whitespace() || matches!(c, '"' | '\'' | '<'))
        {
            out.push_str("<a href=\"");
            out.push_str(&escape_html(url));
            out.push_str("\">");
            out.push_str(&escape_html(label));
            out.push_str("</a>");
            rest = after_url;
            at_line_start = false;
            continue;
        }

        let next = rest.chars().next().unwrap();
        match next {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '\n' => {
                out.push('\n');
                at_line_start = true;
                rest = &rest[1..];
                continue;
            }
            _ => out.push(next),
        }
        at_line_start = false;
        rest = &rest[next.len_utf8()..];
    }
    out
}

fn parse_callback(data: &str) -> Option<(Decision, &str)> {
    let mut parts = data.splitn(3, ':');
    if parts.next()? != "ap" {
        return None;
    }
    let decision = match parts.next()? {
        "once" => Decision::Once,
        "always" => Decision::Always,
        "deny" => Decision::Deny,
        _ => return None,
    };
    let approval_id = parts.next()?;
    if approval_id.len() < 8 || approval_id.len() > 64 {
        return None;
    }
    Some((decision, approval_id))
}

/// Strip desktop-only `:::hand` fences (0.74.3): the desktop renders the
/// fenced lines in a handwriting font, but a plain-text channel gets the inner
/// text as-is, with the first line of each handwritten passage marked `✎ `.
/// A fence never leaks literally: an unclosed block still sends its text, and
/// a stray `:::` line is dropped. The newline ending a fence line goes with
/// the fence, so no blank line is left behind.
fn strip_hand_fences(text: &str) -> String {
    // Split into (handwritten, chunk) spans at the fence markers.
    let mut spans: Vec<(bool, &str)> = Vec::new();
    let mut in_hand = false;
    let mut rest = text;
    while !rest.is_empty() {
        if in_hand {
            match rest.find(":::") {
                Some(idx) => {
                    spans.push((true, &rest[..idx]));
                    rest = &rest[idx + 3..];
                    if rest.starts_with('\n') {
                        rest = &rest[1..];
                    }
                    in_hand = false;
                }
                None => {
                    spans.push((true, rest));
                    break;
                }
            }
        } else {
            let open = rest.find(":::hand");
            let stray = rest.find(":::");
            match (open, stray) {
                (Some(open_idx), Some(stray_idx)) if stray_idx < open_idx => {
                    spans.push((false, &rest[..stray_idx]));
                    rest = &rest[stray_idx + 3..];
                    if rest.starts_with('\n') {
                        rest = &rest[1..];
                    }
                }
                (Some(open_idx), _) => {
                    spans.push((false, &rest[..open_idx]));
                    rest = &rest[open_idx + ":::hand".len()..];
                    if rest.starts_with('\n') {
                        rest = &rest[1..];
                    }
                    in_hand = true;
                }
                (None, Some(stray_idx)) => {
                    spans.push((false, &rest[..stray_idx]));
                    rest = &rest[stray_idx + 3..];
                    if rest.starts_with('\n') {
                        rest = &rest[1..];
                    }
                }
                (None, None) => {
                    spans.push((false, rest));
                    break;
                }
            }
        }
    }
    let mut out = String::new();
    for (hand, chunk) in spans {
        if !hand {
            out.push_str(chunk);
            continue;
        }
        // Mark the first non-blank line of the passage.
        let mut marked = false;
        for line in chunk.split_inclusive('\n') {
            if !marked && !line.trim().is_empty() {
                out.push_str("\u{270e} ");
                marked = true;
            }
            out.push_str(line);
        }
    }
    out
}

fn split_message(text: &str) -> Vec<String> {
    if text.chars().count() <= MAX_MESSAGE_CHARS {
        return vec![text.to_owned()];
    }
    let mut parts = Vec::new();
    let mut current = String::new();
    for line in text.lines() {
        if current.chars().count() + line.chars().count() + 1 > MAX_MESSAGE_CHARS {
            if !current.is_empty() {
                parts.push(std::mem::take(&mut current));
            }
            if line.chars().count() > MAX_MESSAGE_CHARS {
                let mut chunk = String::new();
                for character in line.chars() {
                    if chunk.chars().count() >= MAX_MESSAGE_CHARS {
                        parts.push(std::mem::take(&mut chunk));
                    }
                    chunk.push(character);
                }
                if !chunk.is_empty() {
                    current = chunk;
                }
            } else {
                current.push_str(line);
                current.push('\n');
            }
        } else {
            current.push_str(line);
            current.push('\n');
        }
    }
    if !current.trim().is_empty() {
        parts.push(current);
    }
    parts
}

/// Map a Telegram HTTP failure without putting the request URL on the error.
///
/// Reqwest's `Display` appends ` for url (https://api.telegram.org/bot<token>/...)`.
/// `without_url` drops that URL before the string is built. `redact_for_log` still
/// runs so a leftover `bot<token>` segment or Authorization value cannot be logged.
fn telegram_http_error(context: &str, error: reqwest::Error) -> SeraError {
    let rendered = error.without_url();
    SeraError::External(redact_for_log(&format!("Telegram {context}: {rendered}")))
}

fn telegram_rejected(context: &str, description: Option<String>) -> SeraError {
    let detail = description.unwrap_or_else(|| "unknown error".into());
    SeraError::External(redact_for_log(&format!(
        "Telegram {context} rejected: {detail}"
    )))
}

/// Remove Bot API tokens and Authorization material from text that may be logged.
///
/// Call this before the string is stored on an error or formatted into the journal.
fn redact_for_log(text: &str) -> String {
    let without_urls = strip_reqwest_urls(text);
    let without_headers = redact_authorization_headers(&without_urls);
    let without_schemes = redact_scheme_tokens(&without_headers);
    let without_query = redact_query_secrets(&without_schemes);
    redact_bot_segments(&without_query)
}

/// Reqwest writes ` for url (<request-url>)`. Telegram puts the bot token in that URL.
fn strip_reqwest_urls(text: &str) -> String {
    const MARKER: &str = " for url (";
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(index) = rest.find(MARKER) {
        out.push_str(&rest[..index]);
        let after = &rest[index + MARKER.len()..];
        if let Some(end) = after.find(')') {
            rest = &after[end + 1..];
        } else {
            return out;
        }
    }
    out.push_str(rest);
    out
}

fn redact_authorization_headers(text: &str) -> String {
    const NEEDLE: &str = "authorization";
    let lower = text.to_ascii_lowercase();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while let Some(rel) = lower[i..].find(NEEDLE) {
        let start = i + rel;
        let prev_ok = start == 0 || !text.as_bytes()[start - 1].is_ascii_alphanumeric();
        let after = start + NEEDLE.len();
        if !prev_ok {
            out.push_str(&text[i..after]);
            i = after;
            continue;
        }
        let rest = &text[after..];
        let ws = rest.len() - rest.trim_start_matches([' ', '\t']).len();
        let after_ws = &rest[ws..];
        if after_ws.starts_with(':') || after_ws.starts_with('=') {
            let value = &after_ws[1..];
            let value_ws = value.len() - value.trim_start_matches([' ', '\t']).len();
            let value_body = &value[value_ws..];
            let value_len = value_body.find(['\r', '\n']).unwrap_or(value_body.len());
            out.push_str(&text[i..start]);
            out.push_str("Authorization: <redacted>");
            i = after + ws + 1 + value_ws + value_len;
            continue;
        }
        out.push_str(&text[i..after]);
        i = after;
    }
    out.push_str(&text[i..]);
    out
}

fn redact_scheme_tokens(text: &str) -> String {
    let lower = text.to_ascii_lowercase();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < text.len() {
        if let Some((scheme_len, secret_end)) = scheme_token_at(text, &lower, i) {
            out.push_str(&text[i..i + scheme_len]);
            out.push_str(" <redacted>");
            i = secret_end;
            continue;
        }
        let ch = text[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn scheme_token_at(text: &str, lower: &str, i: usize) -> Option<(usize, usize)> {
    const SCHEMES: [&str; 2] = ["bearer", "basic"];
    for scheme in SCHEMES {
        if !lower[i..].starts_with(scheme) {
            continue;
        }
        if i > 0 && text.as_bytes()[i - 1].is_ascii_alphanumeric() {
            continue;
        }
        let after = i + scheme.len();
        let rest = text.get(after..)?;
        if !rest.starts_with(' ') && !rest.starts_with('\t') {
            continue;
        }
        let ws = rest.len() - rest.trim_start_matches([' ', '\t']).len();
        let secret = &rest[ws..];
        if secret.is_empty() || secret.starts_with(['\r', '\n']) {
            continue;
        }
        let secret_len = secret
            .find(|c: char| c.is_whitespace())
            .unwrap_or(secret.len());
        if secret_len == 0 {
            continue;
        }
        return Some((scheme.len(), after + ws + secret_len));
    }
    None
}

fn redact_query_secrets(text: &str) -> String {
    const NAMES: [&str; 7] = [
        "access_token",
        "refresh_token",
        "id_token",
        "bot_token",
        "api_key",
        "apikey",
        "token",
    ];
    let lower = text.to_ascii_lowercase();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < text.len() {
        let mut matched = false;
        for name in NAMES {
            if lower[i..].starts_with(name)
                && text[i + name.len()..].starts_with('=')
                && query_name_boundary(text, i, name)
            {
                out.push_str(&text[i..i + name.len()]);
                out.push_str("=<redacted>");
                let mut j = i + name.len() + 1;
                let bytes = text.as_bytes();
                while j < bytes.len() && !is_query_value_end(bytes[j]) {
                    j += 1;
                }
                i = j;
                matched = true;
                break;
            }
        }
        if matched {
            continue;
        }
        let ch = text[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn query_name_boundary(text: &str, i: usize, name: &str) -> bool {
    if i == 0 {
        return name != "token";
    }
    let prev = text[..i].chars().next_back().unwrap();
    if name == "token" {
        return prev == '?' || prev == '&' || prev == ';';
    }
    !prev.is_ascii_alphanumeric() && prev != '_'
}

fn is_query_value_end(byte: u8) -> bool {
    byte.is_ascii_whitespace()
        || matches!(byte, b'&' | b'#' | b'"' | b'\'' | b')' | b'<' | b'>' | b',')
}

fn redact_bot_segments(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < text.len() {
        if let Some(end) = bot_token_end(text, i) {
            out.push_str("bot<redacted>");
            i = end;
            continue;
        }
        let ch = text[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// `bot<digits>:<secret>` as used in `/bot<token>/method` and `/file/bot<token>/...`.
fn bot_token_end(text: &str, i: usize) -> Option<usize> {
    let rest = text.get(i..)?;
    let mut letters = rest.chars();
    let (b, o, t) = (letters.next()?, letters.next()?, letters.next()?);
    if !b.eq_ignore_ascii_case(&'b')
        || !o.eq_ignore_ascii_case(&'o')
        || !t.eq_ignore_ascii_case(&'t')
    {
        return None;
    }
    if !bot_segment_boundary(text, i) {
        return None;
    }
    let bytes = text.as_bytes();
    let mut j = i + 3;
    if j >= bytes.len() || !bytes[j].is_ascii_digit() {
        return None;
    }
    while j < bytes.len() && bytes[j].is_ascii_digit() {
        j += 1;
    }
    if text[j..].starts_with("%3A") || text[j..].starts_with("%3a") {
        j += 3;
    } else if text[j..].starts_with(':') {
        j += 1;
    } else {
        return None;
    }
    let secret_start = j;
    while j < bytes.len() && is_bot_secret_char(bytes[j]) {
        j += 1;
    }
    if j == secret_start {
        return None;
    }
    Some(j)
}

fn bot_segment_boundary(text: &str, i: usize) -> bool {
    if i == 0 {
        return true;
    }
    if text[..i].ends_with('/') || text[..i].ends_with("%2F") || text[..i].ends_with("%2f") {
        return true;
    }
    match text[..i].chars().next_back() {
        Some(prev) => !prev.is_ascii_alphanumeric(),
        None => true,
    }
}

fn is_bot_secret_char(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-'
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{Action, Approval};
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    #[test]
    fn upload_names_are_confined_and_do_not_overwrite() {
        assert_eq!(safe_upload_name("report.docx"), "report.docx");
        assert_eq!(safe_upload_name("../../etc/passwd"), "passwd");
        assert_eq!(safe_upload_name("Résumé final.docx"), "R-sum--final.docx");
        assert_eq!(safe_upload_name("..."), "upload");
        assert_eq!(safe_upload_name(""), "upload");

        let dir = tempfile::tempdir().unwrap();
        let first = unique_inbox_path(dir.path(), "report.docx", 7);
        assert_eq!(first.file_name().unwrap(), "report.docx");
        std::fs::write(&first, b"x").unwrap();
        let second = unique_inbox_path(dir.path(), "report.docx", 7);
        assert_eq!(second.file_name().unwrap(), "report-7.docx");
    }

    fn default_test_config() -> crate::config::Config {
        let mut config = crate::config::Config::default();
        config.llm.model = "test".into();
        config.llm.base_url = "https://example.com/v1".into();
        config.llm.models = vec!["alternative".into()];
        config.llm.data_egress_approved = true;
        config
    }

    fn runtime_with_config(config: crate::config::Config) -> (Runtime, Store) {
        use crate::config::{BotConfig, LoadedBot};
        use crate::gateway::{Gateway, ToolRegistry};
        use crate::llm::LlmClient;
        use crate::model_router::ModelRouter;
        use crate::policy::Policy;
        let store = Store::open_in_memory(384).unwrap();
        let llm = LlmClient::new("https://example.com/v1", "synthetic-key", 5, 100)
            .unwrap()
            .with_model("test");
        let router = ModelRouter::new(
            &config.llm,
            std::collections::BTreeMap::from([("default".into(), llm)]),
        )
        .unwrap();
        let bot = LoadedBot {
            config: BotConfig {
                title: None,
                description: None,
                name: "main".into(),
                trigger: "command".into(),
                model: None,
                system_prompt: "unused".into(),
                skills: vec![],
                tools: vec![],
                require_approval: vec![],
                enabled: true,
                temperature: None,
                thinking: None,
                role: crate::orchestration::BotRole::Orchestrator,
                delegates: vec![],
                route: None,
                fallbacks: Vec::new(),
                failover: Default::default(),
                catalog_only: false,
                strict_tools: false,
                packs: Vec::new(),
            },
            prompt: "test".into(),
        };
        let runtime = Runtime::new(
            Arc::new(config),
            store.clone(),
            Gateway::new(
                store.clone(),
                Arc::new(Policy::empty()),
                ToolRegistry::default(),
                1,
                false,
            ),
            router,
            vec![bot],
            Arc::new(crate::runtime::NullNotifier),
            tokio_util::sync::CancellationToken::new(),
        )
        .unwrap();
        (runtime, store)
    }

    fn model_runtime() -> (Runtime, Store) {
        runtime_with_config(default_test_config())
    }

    #[test]
    fn model_commands_list_select_and_keep_conversations_separate() {
        let (runtime, store) = model_runtime();
        let admin = store.admin_user_id().unwrap();
        let listing = model_command(&runtime, &admin, "20", "/models")
            .unwrap()
            .unwrap();
        assert!(listing.contains("default / test"));
        assert!(listing.contains("default / alternative"));
        let grouped = model_command(&runtime, &admin, "20", "/providers")
            .unwrap()
            .unwrap();
        assert!(grouped.contains("default (approved)"));
        assert!(grouped.contains("  - test"));
        assert!(grouped.contains("  - alternative"));
        let typo = model_command(&runtime, &admin, "20", "/providors")
            .unwrap()
            .unwrap();
        assert!(typo.contains("default (approved)"));
        assert!(!listing.contains("synthetic-key"));
        assert!(!listing.contains("example.com"));
        let reply = model_command(&runtime, &admin, "20", "/model default alternative")
            .unwrap()
            .unwrap();
        assert!(reply.contains("alternative"));
        assert_eq!(
            runtime.model_selection(&admin, "20", "main").unwrap().model,
            "alternative"
        );
        assert_eq!(
            runtime.model_selection(&admin, "21", "main").unwrap().model,
            "test"
        );
        assert_eq!(store.pending_task_count(&admin).unwrap(), 0);
    }

    #[test]
    fn malformed_model_commands_do_not_change_selection_or_capture_other_commands() {
        let (runtime, store) = model_runtime();
        let admin = store.admin_user_id().unwrap();
        for command in [
            "/model missing unknown",
            "/model default",
            "/model default alternative extra",
        ] {
            assert!(
                model_command(&runtime, &admin, "20", command)
                    .unwrap()
                    .is_some()
            );
            assert_eq!(
                runtime.model_selection(&admin, "20", "main").unwrap().model,
                "test"
            );
        }
        assert!(
            model_command(
                &runtime,
                &admin,
                "20",
                "/model@ExampleBot default alternative"
            )
            .unwrap()
            .unwrap()
            .contains("without an @username")
        );
        assert_eq!(
            runtime.model_selection(&admin, "20", "main").unwrap().model,
            "test"
        );
        assert!(
            model_command(&runtime, &admin, "20", "/modeling")
                .unwrap()
                .is_none()
        );
        assert!(
            model_command(&runtime, &admin, "20", "hello")
                .unwrap()
                .is_none()
        );
    }

    #[tokio::test]
    async fn unauthorized_model_command_cannot_change_selection() {
        let (runtime, store) = model_runtime();
        let admin = store.admin_user_id().unwrap();
        let client = TelegramClient::new("123:abc", 10, 20).unwrap();
        let update: Update = serde_json::from_value(json!({
            "update_id": 991,
            "message": {"message_id": 1, "chat": {"id":20}, "from":{"id":99}, "text":"/model default alternative"}
        })).unwrap();
        // (99, 20) is unbound: the message is ignored, never routed as the admin.
        client
            .handle_update(&runtime, &store, None, update)
            .await
            .unwrap();
        assert_eq!(
            runtime.model_selection(&admin, "20", "main").unwrap().model,
            "test"
        );
    }

    #[test]
    fn parses_approval_callbacks() {
        assert_eq!(
            parse_callback("ap:once:12345678-abcd"),
            Some((Decision::Once, "12345678-abcd"))
        );
        assert_eq!(
            parse_callback("ap:always:12345678-abcd"),
            Some((Decision::Always, "12345678-abcd"))
        );
        assert_eq!(parse_callback("ap:everything:12345678"), None);
        assert_eq!(parse_callback("bad"), None);
    }

    #[test]
    fn the_configured_owner_pair_bootstraps_the_admin_binding() {
        let store = Store::open_in_memory(384).unwrap();
        let admin = store.admin_user_id().unwrap();
        let client = TelegramClient::new("123:abc_DEF", 10, 20).unwrap();
        client.bootstrap_admin_binding(&store).unwrap();
        let binding = store.telegram_binding(10, 20).unwrap().unwrap();
        assert_eq!(binding.user_id, admin);
        assert!(client.bound_user(&store, 10, 20).unwrap().is_some());
        assert!(client.bound_user(&store, 11, 20).unwrap().is_none());
        assert!(client.bound_user(&store, 10, 21).unwrap().is_none());
        // Idempotent: a second call keeps the same binding and adds no row.
        client.bootstrap_admin_binding(&store).unwrap();
        assert_eq!(
            store.telegram_binding(10, 20).unwrap().unwrap().user_id,
            admin
        );
    }

    #[test]
    fn parses_start_codes_only_for_the_linking_command() {
        assert_eq!(start_code(Some("/start abc")), Some("abc"));
        assert_eq!(start_code(Some("/start@SeraBot abc")), Some("abc"));
        assert_eq!(start_code(Some("/start")), None);
        assert_eq!(start_code(Some("/start a b")), None);
        assert_eq!(start_code(Some("/status abc")), None);
        assert_eq!(start_code(None), None);
    }

    #[tokio::test]
    async fn a_linking_code_binds_a_member_and_unlink_stops_routing() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/bot123:abc/sendMessage"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(json!({"ok": true, "result": {}})),
            )
            .mount(&server)
            .await;
        let (runtime, store) = model_runtime();
        let member = store
            .create_user("microsoft:tg-member", "tg@example.example", "TG Member")
            .unwrap()
            .id;
        let client = TelegramClient::new("123:abc", 10, 20)
            .unwrap()
            .with_base_url(server.uri())
            .with_store(store.clone());

        let message = |update_id: i64, text: &str| -> Update {
            serde_json::from_value(json!({
                "update_id": update_id,
                "message": {
                    "message_id": 1,
                    "chat": {"id": 30, "type": "private"},
                    "from": {"id": 40},
                    "text": text,
                }
            }))
            .unwrap()
        };

        // Unbound chat: a normal message is ignored, exactly as before.
        client
            .handle_update(&runtime, &store, None, message(1001, "hello"))
            .await
            .unwrap();
        assert_eq!(store.pending_task_count(&member).unwrap(), 0);

        // A console-issued code links the chat to the member.
        let code = "ab".repeat(32);
        store
            .put_telegram_link_code(
                &sha256_hex(&code),
                &member,
                chrono::Utc::now() + chrono::Duration::minutes(5),
            )
            .unwrap();
        client
            .handle_update(
                &runtime,
                &store,
                None,
                message(1002, &format!("/start {code}")),
            )
            .await
            .unwrap();
        let binding = store.telegram_binding(40, 30).unwrap().unwrap();
        assert_eq!(binding.user_id, member);
        // The code is single use.
        assert!(
            store
                .take_telegram_link_code(&sha256_hex(&code))
                .unwrap()
                .is_none()
        );

        // A bound message queues a turn under the member, not the admin.
        client
            .handle_update(&runtime, &store, None, message(1003, "hello"))
            .await
            .unwrap();
        assert_eq!(store.pending_task_count(&member).unwrap(), 1);
        let admin = store.admin_user_id().unwrap();
        assert_eq!(store.pending_task_count(&admin).unwrap(), 0);

        // Unbinding stops routing immediately.
        assert!(store.unlink_telegram(&member).unwrap());
        client
            .handle_update(&runtime, &store, None, message(1004, "hello"))
            .await
            .unwrap();
        assert_eq!(store.pending_task_count(&member).unwrap(), 1);
    }

    #[tokio::test]
    async fn a_disabled_account_stops_receiving_chat_turns() {
        let (runtime, store) = model_runtime();
        let member = store
            .create_user(
                "microsoft:tg-disabled",
                "tg2@example.example",
                "TG Disabled",
            )
            .unwrap()
            .id;
        store.link_telegram(&member, 40, 30).unwrap();
        let client = TelegramClient::new("123:abc", 10, 20).unwrap();
        store
            .set_user_status(&member, crate::store::UserStatus::Disabled)
            .unwrap();
        let update: Update = serde_json::from_value(json!({
            "update_id": 2001,
            "message": {
                "message_id": 1,
                "chat": {"id": 30, "type": "private"},
                "from": {"id": 40},
                "text": "hello",
            }
        }))
        .unwrap();
        assert!(client.bound_user(&store, 40, 30).unwrap().is_none());
        client
            .handle_update(&runtime, &store, None, update)
            .await
            .unwrap();
        assert_eq!(store.pending_task_count(&member).unwrap(), 0);
    }

    #[test]
    fn splits_long_messages_without_breaking_characters() {
        let text = "é".repeat(9000);
        let parts = split_message(&text);
        assert!(parts.len() >= 3);
        assert_eq!(parts.concat().chars().filter(|c| *c == 'é').count(), 9000);
    }

    #[test]
    fn rejects_malformed_tokens() {
        assert!(TelegramClient::new("bad token", 1, 1).is_err());
        assert!(TelegramClient::new("123:abc", 0, 1).is_err());
    }

    #[test]
    fn bot_command_menu_covers_owner_commands() {
        let commands = bot_commands();
        assert!(commands.len() >= 12);
        let names: Vec<_> = commands
            .iter()
            .filter_map(|command| command.get("command")?.as_str())
            .collect();
        for expected in [
            "help",
            "status",
            "approvals",
            "ask",
            "models",
            "model",
            "approve_deck",
            "revoke",
        ] {
            assert!(names.contains(&expected), "missing {expected}");
        }
        assert!(names.iter().all(|name| {
            !name.is_empty()
                && name.len() <= 32
                && name
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
        }));
    }

    #[test]
    fn markdown_becomes_telegram_html_and_escapes_raw_tags() {
        let html = markdown_to_telegram_html(
            "## Status\n**bold** and `code` plus [docs](https://example.com)\n<script>x</script>",
        );
        assert!(html.contains("<b>Status</b>"));
        assert!(html.contains("<b>bold</b>"));
        assert!(html.contains("<code>code</code>"));
        assert!(html.contains("<a href=\"https://example.com\">docs</a>"));
        assert!(html.contains("&lt;script&gt;"));
        assert!(!html.contains("<script>"));
    }

    #[tokio::test]
    async fn sends_message_through_bot_api() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/bot123:abc/sendMessage"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(json!({"ok": true, "result": {}})),
            )
            .mount(&server)
            .await;
        let client = TelegramClient::new("123:abc", 10, 20)
            .unwrap()
            .with_base_url(server.uri());
        client.send_message(20, "hello").await.unwrap();
    }

    #[tokio::test]
    async fn registers_command_menu_via_set_my_commands() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/bot123:abc/setMyCommands"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(json!({"ok": true, "result": true})),
            )
            .expect(1)
            .mount(&server)
            .await;
        let client = TelegramClient::new("123:abc", 10, 20)
            .unwrap()
            .with_base_url(server.uri());
        client.register_commands().await.unwrap();
    }

    #[tokio::test]
    async fn html_send_falls_back_to_plain_text() {
        use wiremock::matchers::body_partial_json;
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/bot123:abc/sendMessage"))
            .and(body_partial_json(json!({"parse_mode": "HTML"})))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "ok": false,
                "description": "can't parse entities"
            })))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/bot123:abc/sendMessage"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(json!({"ok": true, "result": {}})),
            )
            .expect(1)
            .mount(&server)
            .await;
        let client = TelegramClient::new("123:abc", 10, 20)
            .unwrap()
            .with_base_url(server.uri());
        client
            .send_message(20, "**hello** <not-a-tag>")
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn rejects_unauthorized_updates() {
        let store = Store::open_in_memory(384).unwrap();
        let client = TelegramClient::new("123:abc", 10, 20).unwrap();
        let update: Update = serde_json::from_value(json!({
            "update_id": 1,
            "message": {
                "message_id": 2,
                "chat": {"id": 99, "type": "private"},
                "from": {"id": 99},
                "text": "hello"
            }
        }))
        .unwrap();
        assert!(
            client
                .bound_user(
                    &store,
                    update.message.as_ref().unwrap().from.as_ref().unwrap().id,
                    update.message.as_ref().unwrap().chat.id
                )
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn telegram_api_url_is_redacted_before_log_formatting() {
        const TOKEN: &str = "000000:FAKE";
        let sample = format!(
            "error sending request for url (https://api.telegram.org/bot{TOKEN}/getUpdates)"
        );
        let logged = format!("Telegram getUpdates failed: {}", redact_for_log(&sample));
        assert!(!logged.contains(TOKEN), "{logged}");
        assert!(!logged.contains("bot000000"), "{logged}");
        assert!(!logged.contains("https://"), "{logged}");
        assert!(logged.contains("Telegram getUpdates failed"), "{logged}");

        let bare = redact_for_log(&format!("https://api.telegram.org/bot{TOKEN}/getUpdates"));
        let bare_logged = format!("Telegram getUpdates failed: {bare}");
        assert!(!bare_logged.contains(TOKEN), "{bare_logged}");
        assert!(
            bare_logged.contains("/bot<redacted>/getUpdates"),
            "{bare_logged}"
        );

        let file = redact_for_log(&format!(
            "https://api.telegram.org/file/bot{TOKEN}/voice/note.ogg"
        ));
        assert!(!file.contains(TOKEN), "{file}");
        assert!(
            file.contains("/file/bot<redacted>/voice/note.ogg"),
            "{file}"
        );

        let encoded = redact_for_log("https://api.telegram.org/bot000000%3AFAKE/getUpdates");
        assert!(!encoded.contains("FAKE"), "{encoded}");
        assert!(encoded.contains("/bot<redacted>/getUpdates"), "{encoded}");

        let header = redact_for_log(&format!("Authorization: Bearer {TOKEN}"));
        assert!(!header.contains(TOKEN), "{header}");
        assert_eq!(header, "Authorization: <redacted>");

        let bearer = redact_for_log(&format!("upstream said Bearer {TOKEN} today"));
        assert!(!bearer.contains(TOKEN), "{bearer}");
        assert!(bearer.contains("Bearer <redacted>"), "{bearer}");

        let query = redact_for_log(&format!(
            "https://example.test/cb?access_token={TOKEN}&ok=1"
        ));
        assert!(!query.contains(TOKEN), "{query}");
        assert!(query.contains("access_token=<redacted>&ok=1"), "{query}");

        let rejected = telegram_rejected(
            "getUpdates",
            Some(format!(
                "Bad Request: https://api.telegram.org/bot{TOKEN}/getUpdates"
            )),
        );
        let rejected_log = rejected.to_string();
        assert!(!rejected_log.contains(TOKEN), "{rejected_log}");
        assert!(rejected_log.contains("bot<redacted>"), "{rejected_log}");

        assert_eq!(
            redact_for_log("error sending request"),
            "error sending request"
        );
        assert_eq!(redact_for_log("botanical both:no"), "botanical both:no");
    }

    const AUDIO_TEST_KEY: &str = "sk-test-audio-value";

    fn audio_test_config(
        dir: &tempfile::TempDir,
        provider_base_url: &str,
        store_key: Option<&str>,
    ) -> crate::config::Config {
        use crate::secrets::{SecretStore, ensure_identity};
        let identity = dir.path().join("identity.txt");
        let secrets = dir.path().join("secrets.age");
        ensure_identity(&identity).unwrap();
        if let Some(key) = store_key {
            let mut store = SecretStore::open_paths(&secrets, &identity).unwrap();
            store.set("test_audio_key", key).unwrap();
            store.save().unwrap();
        }
        let mut config = default_test_config();
        config.base_dir = dir.path().to_path_buf();
        config.secrets.encrypted_file = secrets.to_string_lossy().into_owned();
        config.secrets.identity_file = identity.to_string_lossy().into_owned();
        config.documents.watch_dir = dir.path().join("inbox").to_string_lossy().into_owned();
        config.audio.enabled = true;
        config.audio.telegram_intake = true;
        config.audio.base_url = Some(provider_base_url.into());
        config.audio.api_key_secret = Some("test_audio_key".into());
        config
    }

    fn voice_update(update_id: i64, message_id: i64) -> Update {
        serde_json::from_value(json!({
            "update_id": update_id,
            "message": {
                "message_id": message_id,
                "chat": {"id": 20, "type": "private"},
                "from": {"id": 10},
                "voice": {"file_id": "voice-1", "file_size": 8, "mime_type": "audio/ogg"}
            }
        }))
        .unwrap()
    }

    async fn telegram_voice_server() -> MockServer {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/bot123:abc/getFile"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "ok": true,
                "result": {"file_path": "voice/note.ogg", "file_size": 8}
            })))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/file/bot123:abc/voice/note.ogg"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(b"RIFFfake".to_vec()))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/bot123:abc/sendMessage"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(json!({"ok": true, "result": {}})),
            )
            .mount(&server)
            .await;
        server
    }

    async fn sent_messages(server: &MockServer) -> Vec<String> {
        let requests = server.received_requests().await.unwrap();
        requests
            .iter()
            .filter(|request| request.url.path().ends_with("/sendMessage"))
            .filter_map(|request| {
                let payload: Value = serde_json::from_slice(&request.body).ok()?;
                payload.get("text")?.as_str().map(str::to_owned)
            })
            .collect()
    }

    #[tokio::test]
    async fn voice_note_without_audio_gets_one_friendly_line() {
        let telegram = telegram_voice_server().await;
        let (runtime, store) = runtime_with_config(default_test_config());
        let client = TelegramClient::new("123:abc", 10, 20)
            .unwrap()
            .with_base_url(telegram.uri());
        client.bootstrap_admin_binding(&store).unwrap();
        client
            .handle_update(&runtime, &store, None, voice_update(501, 7))
            .await
            .unwrap();
        let messages = sent_messages(&telegram).await;
        assert_eq!(messages.len(), 1, "{messages:?}");
        let text = &messages[0];
        assert!(!text.contains('\n'), "{text}");
        assert!(!text.contains("audio_transcribe"), "{text}");
        assert!(!text.contains("audio_understand"), "{text}");
        assert!(!text.contains("inbox"), "{text}");
        assert!(text.contains("Settings"), "{text}");
    }

    #[tokio::test]
    async fn voice_note_with_a_failing_provider_gets_exactly_one_line() {
        let provider = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/audio/transcriptions"))
            .respond_with(
                ResponseTemplate::new(503)
                    .set_body_json(json!({"error": {"message": "provider unavailable"}})),
            )
            .mount(&provider)
            .await;
        let telegram = telegram_voice_server().await;
        let dir = tempfile::TempDir::new().unwrap();
        let config = audio_test_config(&dir, &provider.uri(), Some(AUDIO_TEST_KEY));
        let (runtime, store) = runtime_with_config(config);
        let admin = store.admin_user_id().unwrap();
        let client = TelegramClient::new("123:abc", 10, 20)
            .unwrap()
            .with_base_url(telegram.uri());
        client.bootstrap_admin_binding(&store).unwrap();
        client
            .handle_update(&runtime, &store, None, voice_update(502, 8))
            .await
            .unwrap();
        assert_eq!(provider.received_requests().await.unwrap().len(), 1);
        let messages = sent_messages(&telegram).await;
        assert_eq!(messages.len(), 1, "{messages:?}");
        let text = &messages[0];
        assert!(!text.contains('\n'), "{text}");
        assert!(!text.contains("audio_transcribe"), "{text}");
        assert!(!text.contains("audio_understand"), "{text}");
        assert!(!text.contains("inbox"), "{text}");
        assert_eq!(store.pending_task_count(&admin).unwrap(), 0);
    }

    #[tokio::test]
    async fn voice_note_is_transcribed_and_answered_as_the_owner_message() {
        let provider = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/audio/transcriptions"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"text": "buongiorno"})))
            .mount(&provider)
            .await;
        let telegram = telegram_voice_server().await;
        let dir = tempfile::TempDir::new().unwrap();
        let config = audio_test_config(&dir, &provider.uri(), Some(AUDIO_TEST_KEY));
        let (runtime, store) = runtime_with_config(config);
        let admin = store.admin_user_id().unwrap();
        let client = TelegramClient::new("123:abc", 10, 20)
            .unwrap()
            .with_base_url(telegram.uri());
        client.bootstrap_admin_binding(&store).unwrap();
        client
            .handle_update(&runtime, &store, None, voice_update(503, 9))
            .await
            .unwrap();
        let messages = sent_messages(&telegram).await;
        assert!(
            messages.is_empty(),
            "a successful transcription sends no status line: {messages:?}"
        );
        // The transcript is the owner's message in the same chat, so the normal
        // turn pipeline answers it.
        let task = store
            .claim_task("test-worker", 60)
            .unwrap()
            .expect("a queued owner turn");
        assert_eq!(task.kind, "turn");
        assert_eq!(task.payload["text"], json!("buongiorno"));
        assert_eq!(task.payload["conversation_id"], json!("20"));
        assert_eq!(task.payload["source"], json!("owner"));
        // The original recording is still stored in the owner's inbox directory.
        assert!(
            dir.path()
                .join("inbox")
                .join(&admin)
                .join("telegram")
                .join("9.ogg")
                .is_file()
        );
    }

    #[tokio::test]
    async fn an_uploaded_document_is_named_under_the_owners_folder() {
        let telegram = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/bot123:abc/getFile"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "ok": true,
                "result": {"file_path": "docs/report.docx", "file_size": 8}
            })))
            .mount(&telegram)
            .await;
        Mock::given(method("GET"))
            .and(path("/file/bot123:abc/docs/report.docx"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(b"PK\x03\x04fake".to_vec()))
            .mount(&telegram)
            .await;
        Mock::given(method("POST"))
            .and(path("/bot123:abc/sendMessage"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(json!({"ok": true, "result": {}})),
            )
            .mount(&telegram)
            .await;
        let dir = tempfile::TempDir::new().unwrap();
        let mut config = default_test_config();
        config.base_dir = dir.path().to_path_buf();
        config.documents.watch_dir = dir.path().join("inbox").to_string_lossy().into_owned();
        let (runtime, store) = runtime_with_config(config);
        let admin = store.admin_user_id().unwrap();
        let client = TelegramClient::new("123:abc", 10, 20)
            .unwrap()
            .with_base_url(telegram.uri());
        client.bootstrap_admin_binding(&store).unwrap();
        let update: Update = serde_json::from_value(json!({
            "update_id": 601,
            "message": {
                "message_id": 11,
                "chat": {"id": 20, "type": "private"},
                "from": {"id": 10},
                "document": {"file_id": "doc-1", "file_name": "report.docx", "file_size": 8}
            }
        }))
        .unwrap();
        client
            .handle_update(&runtime, &store, None, update)
            .await
            .unwrap();
        // The reply names the file the way the inbox tools take it: under the
        // owner's own folder, and the file is there.
        let messages = sent_messages(&telegram).await;
        assert_eq!(messages.len(), 1, "{messages:?}");
        assert!(
            messages[0].contains(&format!("{admin}/report.docx")),
            "{messages:?}"
        );
        assert!(
            dir.path()
                .join("inbox")
                .join(&admin)
                .join("report.docx")
                .is_file()
        );
    }

    #[test]
    fn markdown_to_telegram_html_renders_expected_constructs() {
        assert_eq!(
            markdown_to_telegram_html("### **3. Cosa NON ho**"),
            "<b>3. Cosa NON ho</b>"
        );
        assert_eq!(
            markdown_to_telegram_html("- **`firecrawl_search`**"),
            "• <b><code>firecrawl_search</code></b>"
        );
        assert_eq!(markdown_to_telegram_html("---"), "──────────");
        assert_eq!(
            markdown_to_telegram_html("```json\n{\"a\": 1}\n```"),
            "<pre>{\"a\": 1}</pre>"
        );
        assert_eq!(markdown_to_telegram_html("*Nota*"), "<i>Nota</i>");
    }

    // ---- conversation origin isolation -------------------------------

    fn notice() -> ApprovalNotice {
        let now = chrono::Utc::now();
        ApprovalNotice {
            approval: Approval {
                id: "ap-1".into(),
                action_id: "ac-1".into(),
                tool: "send_email".into(),
                summary: "Send a synthetic email".into(),
                state: "pending".into(),
                scope: None,
                expires_at: now + chrono::Duration::hours(1),
                created_at: now,
                decided_at: None,
                note: None,
            },
            action: Action {
                id: "ac-1".into(),
                tool: "send_email".into(),
                task_id: None,
                turn_id: None,
                canonical_args: "{}".into(),
                canonical_hash: "h".into(),
                destination: None,
                artifact_hash: None,
                policy_version: "p".into(),
                status: "pending".into(),
                outcome: None,
                created_at: now,
                updated_at: now,
            },
        }
    }

    async fn telegram_fixture() -> (MockServer, TelegramClient, Store, String) {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(json!({"ok": true, "result": {}})),
            )
            .mount(&server)
            .await;
        let store = Store::open_in_memory(384).unwrap();
        let admin = store.admin_user_id().unwrap();
        let client = TelegramClient::new("123:abc", 10, 20)
            .unwrap()
            .with_base_url(server.uri())
            .with_store(store.clone());
        client.bootstrap_admin_binding(&store).unwrap();
        (server, client, store, admin)
    }

    #[tokio::test]
    async fn app_conversations_produce_zero_telegram_sends() {
        let (server, client, store, admin) = telegram_fixture().await;
        store
            .set_conversation_origin(&admin, "dir:research", "app")
            .unwrap();
        // A conversation created lazily by the app defaults to the app origin.
        store
            .ensure_conversation_accepts_turns(&admin, "app-chat-1")
            .unwrap();
        for id in ["dir:research", "app-chat-1"] {
            client.send_text(&admin, id, "reply").await.unwrap();
            client
                .send_voice(&admin, id, "reply", b"audio")
                .await
                .unwrap();
            client
                .approval_requested(&admin, id, &notice())
                .await
                .unwrap();
        }
        assert!(server.received_requests().await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn edit_approval_resolved_updates_message_and_clears_inline_keyboard() {
        let (server, client, _store, _admin) = telegram_fixture().await;
        let mut n = notice();
        n.approval.state = "approved_once".into();
        client
            .edit_approval_resolved(20, 777, &n.approval, "Approved")
            .await
            .unwrap();
        let reqs = server.received_requests().await.unwrap();
        assert_eq!(reqs.len(), 1);
        assert!(reqs[0].url.path().ends_with("/editMessageText"));
        let body: Value = serde_json::from_slice(&reqs[0].body).unwrap();
        assert_eq!(body["chat_id"], 20);
        assert_eq!(body["message_id"], 777);
        assert_eq!(body["reply_markup"]["inline_keyboard"], json!([]));
        assert!(body["text"].as_str().unwrap().contains("Approval Approved"));
    }

    #[tokio::test]
    async fn telegram_conversations_deliver_text_and_approvals_to_telegram() {
        let (server, client, store, admin) = telegram_fixture().await;
        store
            .set_conversation_origin(&admin, "20", ORIGIN_TELEGRAM)
            .unwrap();
        client.send_text(&admin, "20", "reply").await.unwrap();
        client
            .approval_requested(&admin, "20", &notice())
            .await
            .unwrap();
        let requests = server.received_requests().await.unwrap();
        assert_eq!(requests.len(), 2);
        assert!(
            requests
                .iter()
                .all(|request| String::from_utf8_lossy(&request.body).contains("\"chat_id\":20"))
        );
    }

    #[tokio::test]
    async fn a_delegated_handoff_reports_back_to_telegram_only() {
        // A handoff keeps the originating conversation id, so the specialist's
        // reply is routed by that conversation's origin alone.
        let (server, client, store, admin) = telegram_fixture().await;
        store
            .set_conversation_origin(&admin, "20", ORIGIN_TELEGRAM)
            .unwrap();
        store
            .set_conversation_origin(&admin, "dir:analyst", "app")
            .unwrap();
        client
            .send_text(&admin, "20", "Queued handoff to analyst.")
            .await
            .unwrap();
        client
            .send_text(&admin, "20", "analyst: the figures are ready")
            .await
            .unwrap();
        assert_eq!(server.received_requests().await.unwrap().len(), 2);
        client
            .send_text(&admin, "dir:analyst", "analyst: the figures are ready")
            .await
            .unwrap();
        assert_eq!(server.received_requests().await.unwrap().len(), 2);
    }

    #[tokio::test]
    async fn explicit_system_notifications_still_reach_the_linked_chat() {
        let (server, client, _store, admin) = telegram_fixture().await;
        // Startup alert and scheduled routines use ids with no conversation row.
        client
            .send_text(&admin, "system", "SeraBot 0.0.0 started")
            .await
            .unwrap();
        client
            .send_text(&admin, "owner", "Morning brief")
            .await
            .unwrap();
        assert_eq!(server.received_requests().await.unwrap().len(), 2);
    }

    #[tokio::test]
    async fn origin_routing_never_crosses_users() {
        let (server, client, store, admin) = telegram_fixture().await;
        let member = store
            .create_user("microsoft:origin-member", "o@example.example", "Member")
            .unwrap()
            .id;
        // The member has no linked chat: nothing is sent even for their own
        // Telegram-origin conversation.
        store
            .set_conversation_origin(&member, "77", ORIGIN_TELEGRAM)
            .unwrap();
        client.send_text(&member, "77", "hi").await.unwrap();
        // The admin cannot reach the member's conversation id either.
        client.send_text(&admin, "77", "hi").await.unwrap();
        assert!(server.received_requests().await.unwrap().is_empty());
        assert!(store.conversation_origin(&admin, "77").unwrap().is_none());
    }

    #[tokio::test]
    async fn inbound_telegram_messages_mark_the_chat_conversation() {
        let (server, client, store, admin) = telegram_fixture().await;
        let (runtime, _) = model_runtime();
        let _ = &server;
        let update: Update = serde_json::from_value(json!({
            "update_id": 5001,
            "message": {
                "message_id": 1,
                "chat": {"id": 20, "type": "private"},
                "from": {"id": 10},
                "text": "/status"
            }
        }))
        .unwrap();
        client
            .handle_update(&runtime, &store, None, update)
            .await
            .unwrap();
        assert_eq!(
            store.conversation_origin(&admin, "20").unwrap().as_deref(),
            Some("telegram")
        );
    }

    #[test]
    fn hand_fences_never_reach_plain_text_channels() {
        assert_eq!(strip_hand_fences("plain text"), "plain text");
        assert_eq!(
            strip_hand_fences("Hello\n:::hand\nDear diary\n:::\nBye"),
            "Hello\n\u{270e} Dear diary\nBye"
        );
        assert_eq!(
            strip_hand_fences(":::hand\none\ntwo\n:::"),
            "\u{270e} one\ntwo\n"
        );
        // Unclosed block still sends its text, without the fence.
        assert_eq!(
            strip_hand_fences(":::hand\nnever closed"),
            "\u{270e} never closed"
        );
        // A stray fence line is dropped.
        assert_eq!(strip_hand_fences("a\n:::\nb"), "a\nb");
        // Two passages are each marked.
        assert_eq!(
            strip_hand_fences(":::hand\nfirst\n:::\nmiddle\n:::hand\nsecond\n:::"),
            "\u{270e} first\nmiddle\n\u{270e} second\n"
        );
    }
}
