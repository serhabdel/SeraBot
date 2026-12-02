//! v0.74.43 client methods for documents, library actions, prompt templates,
//! skills CRUD, TTS, conversation export, circle members/grants/audit,
//! provider gateway start, conversation reply-mode, and routine runs.

use super::*;

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct IndexedDocument {
    pub id: String,
    pub filename: String,
    #[serde(default)]
    pub source_path: String,
    #[serde(default)]
    pub pages: i64,
    #[serde(default)]
    pub chunks: i64,
    #[serde(default)]
    pub updated_at: String,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct PromptTemplate {
    pub id: String,
    pub slash: String,
    pub title: String,
    pub body: String,
    #[serde(default)]
    pub bot_name: Option<String>,
    #[serde(default)]
    pub updated_at: String,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct SkillDetail {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub user_owned: bool,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct CircleUser {
    pub id: String,
    pub email: Option<String>,
    pub display_name: Option<String>,
    pub role: String,
    pub status: String,
    #[serde(default)]
    pub created_at: String,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct InviteEntry {
    pub id: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub uses_total: u32,
    #[serde(default)]
    pub uses_left: u32,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub expires_at: String,
    #[serde(default)]
    pub created_by: String,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub revoked_at: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct InvitesDirectory {
    #[serde(default)]
    pub invites: Vec<InviteEntry>,
    #[serde(default)]
    pub auth_enabled: bool,
    #[serde(default)]
    pub max_users: usize,
    #[serde(default)]
    pub user_count: usize,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct InviteReply {
    #[serde(alias = "token")]
    pub code: String,
    #[serde(default)]
    pub invite: Option<InviteEntry>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct AdminGrant {
    pub grantee: String,
    pub provider: String,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub revoked_at: Option<String>,
    #[serde(default)]
    pub active: bool,
}

fn de_id_any<'de, D>(deserializer: D) -> Result<String, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let val = serde_json::Value::deserialize(deserializer)?;
    match val {
        serde_json::Value::String(s) => Ok(s),
        serde_json::Value::Number(n) => Ok(n.to_string()),
        _ => Ok(String::new()),
    }
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct AuditEntry {
    #[serde(default, deserialize_with = "de_id_any")]
    pub id: String,
    #[serde(default, alias = "user_id")]
    pub actor: String,
    pub event: String,
    #[serde(default)]
    pub tool: Option<String>,
    #[serde(default, alias = "created_at")]
    pub at: String,
    #[serde(default)]
    pub details: Option<serde_json::Value>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct RoutineRunEntry {
    pub id: String,
    pub routine_name: String,
    pub status: String,
    #[serde(default)]
    pub summary: Option<String>,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub started_at: String,
    #[serde(default)]
    pub finished_at: Option<String>,
}

#[derive(Deserialize)]
struct DocumentsEnvelope {
    #[serde(default)]
    documents: Vec<IndexedDocument>,
}

#[derive(Deserialize)]
struct PromptsEnvelope {
    #[serde(default)]
    prompts: Vec<PromptTemplate>,
}

#[derive(Deserialize)]
struct PromptEnvelope {
    prompt: PromptTemplate,
}

#[derive(Deserialize)]
struct SkillDetailEnvelope {
    skill: SkillDetail,
}

#[derive(Deserialize)]
struct UsersEnvelope {
    #[serde(default)]
    users: Vec<CircleUser>,
}

#[derive(Deserialize)]
struct GrantsEnvelope {
    #[serde(default)]
    grants: Vec<AdminGrant>,
}

#[derive(Deserialize)]
struct AuditEnvelope {
    #[serde(default, alias = "entries")]
    audit: Vec<AuditEntry>,
}

#[derive(Serialize)]
struct MintInviteBody<'a> {
    uses: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    expires_in_hours: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    label: Option<&'a str>,
}

#[derive(Serialize)]
struct CreateGrantBody<'a> {
    grantee: &'a str,
    provider: &'a str,
}

#[derive(Deserialize)]
struct RoutineRunsEnvelope {
    #[serde(default)]
    runs: Vec<RoutineRunEntry>,
}

#[derive(Serialize)]
struct UpsertPromptBody<'a> {
    slash: &'a str,
    title: &'a str,
    body: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    bot_name: Option<&'a str>,
}

#[derive(Serialize)]
struct UpdateSkillBody<'a> {
    description: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    body: Option<&'a str>,
}

#[derive(Serialize)]
struct PatchLibraryBody<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    display_name: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tags: Option<&'a [String]>,
}

#[derive(Serialize)]
struct AttachLibraryBody<'a> {
    conversation_id: &'a str,
}

#[derive(Serialize)]
struct SpeakBody<'a> {
    text: &'a str,
}

#[derive(Serialize)]
struct ReplyModeBody<'a> {
    mode: &'a str,
}

impl ApiClient {
    pub fn list_documents(&self) -> Result<Vec<IndexedDocument>, ApiError> {
        let env: DocumentsEnvelope =
            self.panel_json::<_, ()>(Method::GET, &["v1", "documents"], None)?;
        Ok(env.documents)
    }

    pub fn upload_document(
        &self,
        filename: &str,
        bytes: &[u8],
    ) -> Result<serde_json::Value, ApiError> {
        let name = filename.trim();
        if name.is_empty()
            || name.len() > 255
            || name
                .chars()
                .any(|c| c.is_control() || matches!(c, '/' | '\\'))
        {
            return Err(ApiError::Validation("Pick a file with a plain name."));
        }
        if bytes.is_empty() {
            return Err(ApiError::Validation("That file is empty."));
        }
        let mut url = self.endpoint.clone();
        url.path_segments_mut()
            .map_err(|_| ApiError::InvalidResponse)?
            .clear()
            .extend(["v1", "documents", "upload"]);
        let response = self
            .client
            .post(url)
            .bearer_auth(self.token.expose_secret())
            .timeout(crate::net_policy::SLOW_TIMEOUT)
            .header("X-Filename", name)
            .header(reqwest::header::CONTENT_TYPE, "application/octet-stream")
            .body(bytes.to_vec())
            .send()
            .map_err(|_| ApiError::Transport)?;
        let status = response.status();
        let mut body = Zeroizing::new(Vec::new());
        response
            .take(MAX_RESPONSE + 1)
            .read_to_end(&mut body)
            .map_err(|_| ApiError::Transport)?;
        if body.len() as u64 > MAX_RESPONSE {
            return Err(ApiError::TooLarge);
        }
        if !status.is_success() {
            if let Some(msg) = rejection_message(&body) {
                return Err(ApiError::Rejected(msg));
            }
            return Err(ApiError::Http(status.as_u16()));
        }
        serde_json::from_slice(&body).map_err(|_| ApiError::InvalidResponse)
    }

    pub fn delete_document(&self, id: &str) -> Result<(), ApiError> {
        let _: serde_json::Value =
            self.panel_json::<_, ()>(Method::DELETE, &["v1", "documents", id], None)?;
        Ok(())
    }

    pub fn reindex_document(&self, id: &str) -> Result<(), ApiError> {
        let _: serde_json::Value =
            self.panel_json::<_, ()>(Method::POST, &["v1", "documents", id, "reindex"], None)?;
        Ok(())
    }

    pub fn patch_library_item(
        &self,
        hash: &str,
        display_name: Option<&str>,
        tags: Option<&[String]>,
    ) -> Result<(), ApiError> {
        let body = PatchLibraryBody { display_name, tags };
        let _: serde_json::Value =
            self.panel_json(Method::PATCH, &["v1", "library", hash], Some(&body))?;
        Ok(())
    }

    pub fn delete_library_item(&self, hash: &str) -> Result<(), ApiError> {
        let _: serde_json::Value =
            self.panel_json::<_, ()>(Method::DELETE, &["v1", "library", hash], None)?;
        Ok(())
    }

    pub fn index_library_item(&self, hash: &str) -> Result<(), ApiError> {
        let _: serde_json::Value =
            self.panel_json::<_, ()>(Method::POST, &["v1", "library", hash, "index"], None)?;
        Ok(())
    }

    pub fn attach_library_item(&self, hash: &str, conversation_id: &str) -> Result<(), ApiError> {
        let body = AttachLibraryBody { conversation_id };
        let _: serde_json::Value = self.panel_json(
            Method::POST,
            &["v1", "library", hash, "attach"],
            Some(&body),
        )?;
        Ok(())
    }

    pub fn list_prompts(&self) -> Result<Vec<PromptTemplate>, ApiError> {
        let env: PromptsEnvelope =
            self.panel_json::<_, ()>(Method::GET, &["v1", "prompts"], None)?;
        Ok(env.prompts)
    }

    pub fn upsert_prompt(
        &self,
        slash: &str,
        title: &str,
        body: &str,
        bot_name: Option<&str>,
    ) -> Result<PromptTemplate, ApiError> {
        let req = UpsertPromptBody {
            slash,
            title,
            body,
            bot_name,
        };
        let env: PromptEnvelope = self.panel_json(Method::POST, &["v1", "prompts"], Some(&req))?;
        Ok(env.prompt)
    }

    pub fn delete_prompt(&self, slash: &str) -> Result<(), ApiError> {
        let _: serde_json::Value =
            self.panel_json::<_, ()>(Method::DELETE, &["v1", "prompts", slash], None)?;
        Ok(())
    }

    pub fn get_skill(&self, id: &str) -> Result<SkillDetail, ApiError> {
        let env: SkillDetailEnvelope =
            self.panel_json::<_, ()>(Method::GET, &["v1", "skills", id], None)?;
        Ok(env.skill)
    }

    pub fn update_skill(
        &self,
        id: &str,
        description: &str,
        body: Option<&str>,
    ) -> Result<(), ApiError> {
        let req = UpdateSkillBody { description, body };
        let _: serde_json::Value =
            self.panel_json(Method::PUT, &["v1", "skills", id], Some(&req))?;
        Ok(())
    }

    pub fn delete_skill(&self, id: &str) -> Result<(), ApiError> {
        let _: serde_json::Value =
            self.panel_json::<_, ()>(Method::DELETE, &["v1", "skills", id], None)?;
        Ok(())
    }

    pub fn speak_audio(&self, text: &str) -> Result<Vec<u8>, ApiError> {
        let req = SpeakBody { text };
        self.panel_exchange(Method::POST, &["v1", "audio", "speak"], Some(&req))
            .map(|b| b.to_vec())
    }

    pub fn export_conversation(&self, id: &str, format: &str) -> Result<String, ApiError> {
        let bytes = self.panel_exchange_query::<()>(
            Method::GET,
            &["v1", "conversations", id, "export"],
            &[("format", format)],
            None,
        )?;
        String::from_utf8(bytes.to_vec()).map_err(|_| ApiError::InvalidResponse)
    }

    pub fn list_users(&self) -> Result<Vec<CircleUser>, ApiError> {
        let env: UsersEnvelope = self.panel_json::<_, ()>(Method::GET, &["v1", "users"], None)?;
        Ok(env.users)
    }

    pub fn list_invites(&self) -> Result<InvitesDirectory, ApiError> {
        self.panel_json::<_, ()>(Method::GET, &["v1", "auth", "invites"], None)
    }

    pub fn create_invite(
        &self,
        uses: u32,
        expires_in_hours: Option<u32>,
        label: Option<&str>,
    ) -> Result<InviteReply, ApiError> {
        let body = MintInviteBody {
            uses: uses.clamp(1, 100),
            expires_in_hours,
            label: label.map(str::trim).filter(|s| !s.is_empty()),
        };
        self.panel_json(Method::POST, &["v1", "auth", "invites"], Some(&body))
    }

    pub fn revoke_invite(&self, id: &str) -> Result<(), ApiError> {
        let _: serde_json::Value =
            self.panel_json::<_, ()>(Method::DELETE, &["v1", "auth", "invites", id], None)?;
        Ok(())
    }

    pub fn disable_user(&self, id: &str) -> Result<(), ApiError> {
        let _: serde_json::Value =
            self.panel_json::<_, ()>(Method::POST, &["v1", "users", id, "disable"], None)?;
        Ok(())
    }

    pub fn enable_user(&self, id: &str) -> Result<(), ApiError> {
        let _: serde_json::Value =
            self.panel_json::<_, ()>(Method::POST, &["v1", "users", id, "enable"], None)?;
        Ok(())
    }

    pub fn list_admin_grants(&self) -> Result<Vec<AdminGrant>, ApiError> {
        let env: GrantsEnvelope =
            self.panel_json::<_, ()>(Method::GET, &["v1", "admin", "grants"], None)?;
        Ok(env.grants)
    }

    pub fn create_admin_grant(&self, grantee: &str, provider: &str) -> Result<(), ApiError> {
        let body = CreateGrantBody { grantee, provider };
        let _: serde_json::Value =
            self.panel_json(Method::POST, &["v1", "admin", "grants"], Some(&body))?;
        Ok(())
    }

    pub fn revoke_admin_grant(&self, grantee: &str, provider: &str) -> Result<(), ApiError> {
        let _: serde_json::Value = self.panel_json::<_, ()>(
            Method::DELETE,
            &["v1", "admin", "grants", grantee, provider],
            None,
        )?;
        Ok(())
    }

    pub fn list_audit(&self, limit: usize) -> Result<Vec<AuditEntry>, ApiError> {
        let limit_str = limit.clamp(1, 200).to_string();
        let bytes = self.panel_exchange_query::<()>(
            Method::GET,
            &["v1", "audit"],
            &[("limit", limit_str.as_str())],
            None,
        )?;
        let env: AuditEnvelope =
            serde_json::from_slice(&bytes).map_err(|_| ApiError::InvalidResponse)?;
        Ok(env.audit)
    }

    pub fn start_provider_gateway(&self, provider_id: &str) -> Result<serde_json::Value, ApiError> {
        self.panel_json::<_, ()>(
            Method::POST,
            &["v1", "providers", provider_id, "gateway-start"],
            None,
        )
    }

    pub fn set_conversation_reply_mode(
        &self,
        conversation_id: &str,
        mode: &str,
    ) -> Result<(), ApiError> {
        let body = ReplyModeBody { mode };
        let _: serde_json::Value = self.panel_json(
            Method::PUT,
            &["v1", "conversations", conversation_id, "reply-mode"],
            Some(&body),
        )?;
        Ok(())
    }

    pub fn list_routine_runs(&self, name: &str) -> Result<Vec<RoutineRunEntry>, ApiError> {
        let env: RoutineRunsEnvelope =
            self.panel_json::<_, ()>(Method::GET, &["v1", "routines", name, "runs"], None)?;
        Ok(env.runs)
    }
}
