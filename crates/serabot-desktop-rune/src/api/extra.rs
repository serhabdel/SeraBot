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

    /// `GET /v1/python/status` (v0.75.0).
    pub fn python_status(&self) -> Result<PythonWorkspaceStatus, ApiError> {
        self.panel_json::<_, ()>(Method::GET, &["v1", "python", "status"], None)
    }

    /// `POST /v1/python/install` (v0.75.0): prepare workspace or install validated PyPI wheels.
    pub fn python_install(&self, packages: &[String]) -> Result<PythonInstallResponse, ApiError> {
        #[derive(Serialize)]
        struct Body<'a> {
            packages: &'a [String],
        }
        self.panel_json(
            Method::POST,
            &["v1", "python", "install"],
            Some(&Body { packages }),
        )
    }

    /// `GET /v1/custom-tools` (v0.75.0).
    pub fn list_custom_tools(&self) -> Result<Vec<CustomToolRecord>, ApiError> {
        let env: CustomToolsEnvelope =
            self.panel_json::<_, ()>(Method::GET, &["v1", "custom-tools"], None)?;
        Ok(env.tools)
    }

    /// `GET /v1/custom-tools/{slug}` (v0.75.0).
    pub fn get_custom_tool(&self, slug: &str) -> Result<CustomToolRecord, ApiError> {
        let env: CustomToolEnvelope =
            self.panel_json::<_, ()>(Method::GET, &["v1", "custom-tools", slug], None)?;
        Ok(env.tool)
    }

    /// `PUT /v1/custom-tools/{slug}` (v0.75.0).
    pub fn save_custom_tool(
        &self,
        slug: &str,
        body: &CustomToolSaveBody,
    ) -> Result<CustomToolRecord, ApiError> {
        let env: CustomToolEnvelope =
            self.panel_json(Method::PUT, &["v1", "custom-tools", slug], Some(body))?;
        Ok(env.tool)
    }

    /// `DELETE /v1/custom-tools/{slug}` (v0.75.0).
    pub fn delete_custom_tool(&self, slug: &str) -> Result<(), ApiError> {
        let _: serde_json::Value =
            self.panel_json::<_, ()>(Method::DELETE, &["v1", "custom-tools", slug], None)?;
        Ok(())
    }

    /// `POST /v1/custom-tools/{slug}/test` (v0.75.0).
    pub fn test_custom_tool(
        &self,
        slug: &str,
        args: &serde_json::Value,
    ) -> Result<CustomToolTestResponse, ApiError> {
        #[derive(Serialize)]
        struct Body<'a> {
            args: &'a serde_json::Value,
        }
        self.panel_json(
            Method::POST,
            &["v1", "custom-tools", slug, "test"],
            Some(&Body { args }),
        )
    }

    /// `GET /v1/marketplace/custom` (v0.75.0).
    pub fn list_custom_mcp_servers(&self) -> Result<Vec<CustomMcpServerRecord>, ApiError> {
        let env: CustomMcpEnvelope =
            self.panel_json::<_, ()>(Method::GET, &["v1", "marketplace", "custom"], None)?;
        Ok(env.servers)
    }

    /// `POST /v1/marketplace/custom` (v0.75.0).
    pub fn save_custom_mcp_server(
        &self,
        body: &CustomMcpServerSaveBody,
    ) -> Result<CustomMcpServerRecord, ApiError> {
        let env: CustomMcpSingleEnvelope =
            self.panel_json(Method::POST, &["v1", "marketplace", "custom"], Some(body))?;
        Ok(env.server)
    }

    /// `DELETE /v1/marketplace/custom/{slug}` (v0.75.0).
    pub fn delete_custom_mcp_server(&self, slug: &str) -> Result<(), ApiError> {
        let _: serde_json::Value =
            self.panel_json::<_, ()>(Method::DELETE, &["v1", "marketplace", "custom", slug], None)?;
        Ok(())
    }

    /// `GET /v1/marketplace/plugins/{slug}/tools` (v0.75.0): probes/lists tools for a catalog or custom MCP server.
    pub fn list_marketplace_plugin_tools(
        &self,
        slug: &str,
    ) -> Result<Vec<CustomMcpToolRow>, ApiError> {
        let env: CustomMcpToolsEnvelope = self.panel_json::<_, ()>(
            Method::GET,
            &["v1", "marketplace", "plugins", slug, "tools"],
            None,
        )?;
        Ok(env.tools)
    }

    /// `GET /v1/marketplace/integrity` (0.75.6): every pinned tool schema
    /// with its status.
    pub fn list_integrity(&self) -> Result<Vec<crate::marketplace::IntegrityPin>, ApiError> {
        let env: crate::marketplace::IntegrityList =
            self.panel_json::<_, ()>(Method::GET, &["v1", "marketplace", "integrity"], None)?;
        Ok(env.pins)
    }

    /// `GET /v1/marketplace/integrity/changes` (0.75.6): only the pins with
    /// an unaccepted change.
    pub fn list_integrity_changes(
        &self,
    ) -> Result<Vec<crate::marketplace::IntegrityPin>, ApiError> {
        let env: crate::marketplace::IntegrityChanges = self.panel_json::<_, ()>(
            Method::GET,
            &["v1", "marketplace", "integrity", "changes"],
            None,
        )?;
        Ok(env.changes)
    }

    /// `POST /v1/marketplace/integrity/{id}/accept` (0.75.6): re-pin the tool
    /// to its last-seen schema.
    pub fn accept_integrity_change(
        &self,
        id: &str,
    ) -> Result<crate::marketplace::IntegrityPin, ApiError> {
        self.integrity_pin_action(id, "accept")
    }

    /// `POST /v1/marketplace/integrity/{id}/block` (0.75.6): deny the tool
    /// until it is reviewed.
    pub fn block_integrity_pin(
        &self,
        id: &str,
    ) -> Result<crate::marketplace::IntegrityPin, ApiError> {
        self.integrity_pin_action(id, "block")
    }

    /// `POST /v1/marketplace/integrity/{id}/unblock` (0.75.6): lift a block.
    pub fn unblock_integrity_pin(
        &self,
        id: &str,
    ) -> Result<crate::marketplace::IntegrityPin, ApiError> {
        self.integrity_pin_action(id, "unblock")
    }

    fn integrity_pin_action(
        &self,
        id: &str,
        leaf: &str,
    ) -> Result<crate::marketplace::IntegrityPin, ApiError> {
        if !valid_id(id) {
            return Err(ApiError::Validation("That pin id is not valid."));
        }
        let env: IntegrityPinEnvelope = self.panel_json(
            Method::POST,
            &["v1", "marketplace", "integrity", id, leaf],
            Some(&serde_json::json!({})),
        )?;
        Ok(env.pin)
    }

    /// `PUT /v1/routines/{name}` supporting custom routines and extended schedules (v0.75.0).
    pub fn put_custom_routine(
        &self,
        name: &str,
        body: &CustomRoutineBody,
    ) -> Result<serde_json::Value, ApiError> {
        if name.is_empty() || name.len() > 128 {
            return Err(ApiError::Validation("Invalid routine name."));
        }
        if let Some(time) = body.time.as_deref()
            && !Self::valid_routine_time(time)
        {
            return Err(ApiError::Validation("Time must be HH:MM (24-hour)."));
        }
        self.request(Method::PUT, &["v1", "routines", name], &[], Some(body))
    }

    /// Filtered `GET /v1/audit` (v0.75.1).
    pub fn list_audit_filtered(
        &self,
        params: &AuditQueryParams,
    ) -> Result<Vec<AuditEntry>, ApiError> {
        let query = params.to_pairs(100);
        let refs: Vec<(&str, &str)> = query.iter().map(|(k, v)| (*k, v.as_str())).collect();
        let bytes = self.panel_exchange_query::<()>(Method::GET, &["v1", "audit"], &refs, None)?;
        let env: AuditEnvelope =
            serde_json::from_slice(&bytes).map_err(|_| ApiError::InvalidResponse)?;
        Ok(env.audit)
    }

    /// `GET /v1/audit/export.csv` (v0.75.1).
    pub fn export_audit_csv(&self, params: &AuditQueryParams) -> Result<Vec<u8>, ApiError> {
        let query = params.to_pairs(2000);
        let refs: Vec<(&str, &str)> = query.iter().map(|(k, v)| (*k, v.as_str())).collect();
        let bytes = self.panel_exchange_query::<()>(
            Method::GET,
            &["v1", "audit", "export.csv"],
            &refs,
            None,
        )?;
        Ok(bytes.to_vec())
    }

    /// `GET /v1/boundaries` (v0.75.1).
    pub fn list_boundaries(&self) -> Result<Vec<BoundaryRuleRecord>, ApiError> {
        let env: BoundariesEnvelope =
            self.panel_json::<_, ()>(Method::GET, &["v1", "boundaries"], None)?;
        Ok(env.boundaries)
    }

    /// `POST /v1/boundaries` (v0.75.1).
    pub fn create_boundary(
        &self,
        body: &BoundaryRuleSaveBody,
    ) -> Result<BoundaryRuleRecord, ApiError> {
        let env: BoundaryEnvelope =
            self.panel_json(Method::POST, &["v1", "boundaries"], Some(body))?;
        Ok(env.boundary)
    }

    /// `PUT /v1/boundaries/{id}` (v0.75.1).
    pub fn update_boundary(
        &self,
        id: &str,
        body: &BoundaryRuleSaveBody,
    ) -> Result<BoundaryRuleRecord, ApiError> {
        let env: BoundaryEnvelope =
            self.panel_json(Method::PUT, &["v1", "boundaries", id], Some(body))?;
        Ok(env.boundary)
    }

    /// `DELETE /v1/boundaries/{id}` (v0.75.1).
    pub fn delete_boundary(&self, id: &str) -> Result<(), ApiError> {
        let _: serde_json::Value =
            self.panel_json::<_, ()>(Method::DELETE, &["v1", "boundaries", id], None)?;
        Ok(())
    }

    /// `POST /v1/boundaries/dry-run` (v0.75.1).
    pub fn dry_run_boundary(
        &self,
        body: &BoundaryRuleSaveBody,
        limit: usize,
    ) -> Result<BoundaryDryRunReport, ApiError> {
        #[derive(Serialize)]
        struct Body<'a> {
            #[serde(flatten)]
            rule: &'a BoundaryRuleSaveBody,
            limit: usize,
        }
        self.panel_json(
            Method::POST,
            &["v1", "boundaries", "dry-run"],
            Some(&Body { rule: body, limit }),
        )
    }

    /// `GET /v1/skills/proposals` (v0.75.1).
    pub fn list_skill_proposals(&self, status: &str) -> Result<Vec<SkillProposalRecord>, ApiError> {
        let bytes = self.panel_exchange_query::<()>(
            Method::GET,
            &["v1", "skills", "proposals"],
            &[("status", status)],
            None,
        )?;
        let env: SkillProposalsEnvelope =
            serde_json::from_slice(&bytes).map_err(|_| ApiError::InvalidResponse)?;
        Ok(env.proposals)
    }

    /// `POST /v1/skills/proposals/{id}/approve` (v0.75.1).
    pub fn approve_skill_proposal(
        &self,
        id: &str,
        description: Option<&str>,
        body: Option<&str>,
    ) -> Result<SkillProposalRecord, ApiError> {
        #[derive(Serialize)]
        struct Body<'a> {
            #[serde(skip_serializing_if = "Option::is_none")]
            description: Option<&'a str>,
            #[serde(skip_serializing_if = "Option::is_none")]
            body: Option<&'a str>,
        }
        let env: SkillProposalSingleEnvelope = self.panel_json(
            Method::POST,
            &["v1", "skills", "proposals", id, "approve"],
            Some(&Body { description, body }),
        )?;
        Ok(env.proposal)
    }

    /// `POST /v1/skills/proposals/{id}/reject` (v0.75.1).
    pub fn reject_skill_proposal(&self, id: &str) -> Result<SkillProposalRecord, ApiError> {
        let env: SkillProposalSingleEnvelope = self.panel_json::<_, ()>(
            Method::POST,
            &["v1", "skills", "proposals", id, "reject"],
            None,
        )?;
        Ok(env.proposal)
    }

    /// `GET /v1/governance/profiles` (0.75.6): list saved governance profiles.
    pub fn list_governance_profiles(&self) -> Result<Vec<GovernanceProfileRecord>, ApiError> {
        let env: GovernanceProfilesEnvelope =
            self.panel_json::<_, ()>(Method::GET, &["v1", "governance", "profiles"], None)?;
        Ok(env.profiles)
    }

    /// `POST /v1/governance/profiles` (0.75.6): create a profile from the
    /// caller's current governance state.
    pub fn create_governance_profile_from_current(
        &self,
        name: &str,
        description: &str,
    ) -> Result<GovernanceProfileRecord, ApiError> {
        let env: GovernanceProfileEnvelope = self.panel_json(
            Method::POST,
            &["v1", "governance", "profiles"],
            Some(&GovernanceProfileCreateBody {
                name,
                description,
                toml: None,
                from_current: true,
            }),
        )?;
        Ok(env.profile)
    }

    /// `GET /v1/governance/profiles/{id}` (0.75.6): get one profile with its TOML.
    pub fn get_governance_profile(&self, id: &str) -> Result<GovernanceProfileDetail, ApiError> {
        let env: GovernanceProfileDetailEnvelope =
            self.panel_json::<_, ()>(Method::GET, &["v1", "governance", "profiles", id], None)?;
        Ok(env.profile)
    }

    /// `PUT /v1/governance/profiles/{id}` (0.75.6): update a profile.
    pub fn update_governance_profile(
        &self,
        id: &str,
        name: &str,
        description: &str,
        toml: &str,
    ) -> Result<GovernanceProfileRecord, ApiError> {
        let env: GovernanceProfileEnvelope = self.panel_json(
            Method::PUT,
            &["v1", "governance", "profiles", id],
            Some(&GovernanceProfileUpdateBody {
                name,
                description,
                toml,
            }),
        )?;
        Ok(env.profile)
    }

    /// `DELETE /v1/governance/profiles/{id}` (0.75.6).
    pub fn delete_governance_profile(&self, id: &str) -> Result<(), ApiError> {
        let _: serde_json::Value =
            self.panel_json::<_, ()>(Method::DELETE, &["v1", "governance", "profiles", id], None)?;
        Ok(())
    }

    /// `GET /v1/governance/profiles/{id}/export` (0.75.6): download the TOML.
    pub fn export_governance_profile(&self, id: &str) -> Result<String, ApiError> {
        let bytes = self.panel_exchange::<()>(
            Method::GET,
            &["v1", "governance", "profiles", id, "export"],
            None,
        )?;
        String::from_utf8(bytes.to_vec()).map_err(|_| ApiError::InvalidResponse)
    }

    /// `POST /v1/governance/profiles/{id}/apply` (0.75.6): apply a profile,
    /// optionally as a dry-run diff preview.
    pub fn apply_governance_profile(
        &self,
        id: &str,
        dry_run: bool,
    ) -> Result<GovernanceApplyReport, ApiError> {
        let query = [("dry_run", if dry_run { "true" } else { "false" })];
        let bytes = self.panel_exchange_query::<()>(
            Method::POST,
            &["v1", "governance", "profiles", id, "apply"],
            &query,
            None,
        )?;
        serde_json::from_slice(&bytes).map_err(|_| ApiError::InvalidResponse)
    }

    /// `POST /v1/governance/export-current` (0.75.6): export current state as TOML.
    pub fn export_current_governance(&self) -> Result<GovernanceExportCurrent, ApiError> {
        self.panel_json::<_, ()>(Method::POST, &["v1", "governance", "export-current"], None)
    }

    /// `POST /v1/governance/import` (0.75.6): import TOML as a new profile.
    pub fn import_governance_profile(
        &self,
        name: &str,
        description: &str,
        toml: &str,
    ) -> Result<GovernanceProfileRecord, ApiError> {
        let env: GovernanceProfileEnvelope = self.panel_json(
            Method::POST,
            &["v1", "governance", "import"],
            Some(&GovernanceProfileImportBody {
                name,
                description,
                toml,
            }),
        )?;
        Ok(env.profile)
    }
}

#[derive(Clone, Debug, Default)]
pub struct AuditQueryParams {
    pub limit: Option<usize>,
    pub event: Option<String>,
    pub tool: Option<String>,
    pub q: Option<String>,
}

impl AuditQueryParams {
    pub fn to_pairs(&self, default_limit: usize) -> Vec<(&'static str, String)> {
        let mut pairs = vec![("limit", self.limit.unwrap_or(default_limit).to_string())];
        if let Some(ev) = self
            .event
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            pairs.push(("event", ev.to_owned()));
        }
        if let Some(t) = self
            .tool
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            pairs.push(("tool", t.to_owned()));
        }
        if let Some(q) = self.q.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            pairs.push(("q", q.to_owned()));
        }
        pairs
    }
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct BoundaryRuleRecord {
    pub id: String,
    #[serde(default)]
    pub user_id: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub bot_pattern: String,
    #[serde(default)]
    pub tool_pattern: String,
    #[serde(default)]
    pub arg_contains: String,
    #[serde(default)]
    pub host_pattern: String,
    pub action: String,
    #[serde(default)]
    pub hit_count: i64,
    #[serde(default)]
    pub last_hit_at: Option<String>,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub updated_at: String,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct BoundaryRuleSaveBody {
    pub name: String,
    pub description: String,
    pub enabled: bool,
    pub bot_pattern: String,
    pub tool_pattern: String,
    pub arg_contains: String,
    pub host_pattern: String,
    pub action: String,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct BoundaryDryRunMatch {
    #[serde(default)]
    pub audit_id: i64,
    #[serde(default)]
    pub at: String,
    #[serde(default)]
    pub event: String,
    #[serde(default)]
    pub tool: String,
    #[serde(default)]
    pub bot: String,
    #[serde(default)]
    pub destination: Option<String>,
    #[serde(default)]
    pub preview: String,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct BoundaryDryRunReport {
    #[serde(default)]
    pub scanned: usize,
    #[serde(default)]
    pub matched_count: usize,
    #[serde(default)]
    pub matches: Vec<BoundaryDryRunMatch>,
}

#[derive(Debug, Deserialize)]
struct BoundariesEnvelope {
    #[serde(default)]
    boundaries: Vec<BoundaryRuleRecord>,
}

#[derive(Debug, Deserialize)]
struct BoundaryEnvelope {
    boundary: BoundaryRuleRecord,
}

// ---------------------------------------------------------------------------
// Governance profiles (0.75.6, Pillar 3)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct GovernanceProfileSummary {
    #[serde(default)]
    pub boundary_rules: usize,
    #[serde(default)]
    pub safety_eval_cases: usize,
    #[serde(default)]
    pub bot_configs: usize,
    #[serde(default)]
    pub turn_limits: bool,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct GovernanceProfileRecord {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub updated_at: String,
    #[serde(default)]
    pub summary: GovernanceProfileSummary,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct GovernanceProfileDetail {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub toml: String,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub updated_at: String,
    #[serde(default)]
    pub summary: GovernanceProfileSummary,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct GovernanceApplyChange {
    #[serde(default)]
    pub section: String,
    #[serde(default)]
    pub key: String,
    #[serde(default)]
    pub change: String,
    #[serde(default)]
    pub detail: String,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct GovernanceApplyReport {
    #[serde(default)]
    pub dry_run: bool,
    #[serde(default)]
    pub changes: Vec<GovernanceApplyChange>,
    #[serde(default)]
    pub applied: usize,
    #[serde(default)]
    pub skipped: usize,
    #[serde(default)]
    pub errors: Vec<String>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct GovernanceExportCurrent {
    #[serde(default)]
    pub toml: String,
    #[serde(default)]
    pub summary: GovernanceProfileSummary,
}

#[derive(Serialize)]
struct GovernanceProfileCreateBody<'a> {
    name: &'a str,
    description: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    toml: Option<&'a str>,
    from_current: bool,
}

#[derive(Serialize)]
struct GovernanceProfileUpdateBody<'a> {
    name: &'a str,
    description: &'a str,
    toml: &'a str,
}

#[derive(Serialize)]
struct GovernanceProfileImportBody<'a> {
    name: &'a str,
    description: &'a str,
    toml: &'a str,
}

#[derive(Debug, Deserialize)]
struct GovernanceProfilesEnvelope {
    #[serde(default)]
    profiles: Vec<GovernanceProfileRecord>,
}

#[derive(Debug, Deserialize)]
struct GovernanceProfileEnvelope {
    profile: GovernanceProfileRecord,
}

#[derive(Debug, Deserialize)]
struct GovernanceProfileDetailEnvelope {
    profile: GovernanceProfileDetail,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct SkillProposalRecord {
    pub id: String,
    #[serde(default)]
    pub user_id: String,
    pub slug: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub rationale: String,
    #[serde(default)]
    pub source_conversation_id: Option<String>,
    #[serde(default)]
    pub source_bot: Option<String>,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub decided_at: Option<String>,
}

#[derive(Debug, Deserialize)]
struct SkillProposalsEnvelope {
    #[serde(default)]
    proposals: Vec<SkillProposalRecord>,
}

#[derive(Debug, Deserialize)]
struct SkillProposalSingleEnvelope {
    proposal: SkillProposalRecord,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct PythonWorkspaceStatus {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub ready: bool,
    #[serde(default)]
    pub installing: bool,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub python_version: Option<String>,
    #[serde(default)]
    pub allow_dynamic_packages: bool,
    #[serde(default)]
    pub wheel_only: bool,
    #[serde(default)]
    pub block_network: bool,
    #[serde(default)]
    pub default_packages: Vec<String>,
    #[serde(default)]
    pub extra_packages: Vec<String>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct PythonInstallResponse {
    #[serde(default)]
    pub installed: Vec<String>,
    #[serde(default)]
    pub status: PythonWorkspaceStatus,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct CustomToolRecord {
    #[serde(default)]
    pub user_id: String,
    pub slug: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub kind: String,
    #[serde(default)]
    pub config: serde_json::Value,
    #[serde(default)]
    pub parameters_schema: serde_json::Value,
    #[serde(default)]
    pub read_only: bool,
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub updated_at: String,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct CustomToolSaveBody {
    pub name: String,
    pub description: String,
    pub kind: String,
    pub config: serde_json::Value,
    pub parameters_schema: serde_json::Value,
    pub read_only: bool,
    pub enabled: bool,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct CustomToolTestResponse {
    #[serde(default)]
    pub content: String,
    #[serde(default)]
    pub data: Option<serde_json::Value>,
    #[serde(default)]
    pub artifact_hash: Option<String>,
    #[serde(default)]
    pub filename: Option<String>,
}

#[derive(Debug, Deserialize)]
struct CustomToolsEnvelope {
    #[serde(default)]
    tools: Vec<CustomToolRecord>,
}

#[derive(Debug, Deserialize)]
struct CustomToolEnvelope {
    tool: CustomToolRecord,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct CustomMcpServerRecord {
    #[serde(default)]
    pub user_id: String,
    pub slug: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub url: String,
    #[serde(default)]
    pub auth_header: String,
    #[serde(default)]
    pub auth_scheme: String,
    #[serde(default)]
    pub has_api_key: bool,
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub updated_at: String,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct CustomMcpServerSaveBody {
    pub slug: String,
    pub name: String,
    pub description: String,
    pub url: String,
    pub auth_header: String,
    pub auth_scheme: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub api_key: Option<String>,
    #[serde(default)]
    pub clear_api_key: bool,
    pub enabled: bool,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct CustomMcpToolRow {
    #[serde(default)]
    pub app: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub read_only: bool,
    #[serde(default)]
    pub destructive: bool,
    #[serde(default)]
    pub mode: Option<String>,
}

#[derive(Debug, Deserialize)]
struct CustomMcpEnvelope {
    #[serde(default)]
    servers: Vec<CustomMcpServerRecord>,
}

#[derive(Debug, Deserialize)]
struct CustomMcpSingleEnvelope {
    server: CustomMcpServerRecord,
}

#[derive(Debug, Deserialize)]
struct CustomMcpToolsEnvelope {
    #[serde(default)]
    tools: Vec<CustomMcpToolRow>,
}

#[derive(Debug, Deserialize)]
struct IntegrityPinEnvelope {
    pin: crate::marketplace::IntegrityPin,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct CustomRoutineBody {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub time: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timezone: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub days: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub interval_minutes: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bot: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct OverviewPausedRoutine {
    pub name: String,
    #[serde(default)]
    pub consecutive_failures: i64,
    #[serde(default)]
    pub paused_reason: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct OverviewSummary {
    #[serde(default)]
    pub pending_approvals: usize,
    #[serde(default)]
    pub paused_routines: Vec<OverviewPausedRoutine>,
    #[serde(default)]
    pub pending_skill_proposals: usize,
    #[serde(default)]
    pub active_boundaries: usize,
    #[serde(default)]
    pub boundary_hits: i64,
    #[serde(default)]
    pub custom_tools_enabled: usize,
    #[serde(default)]
    pub python_ready: bool,
    #[serde(default)]
    pub automation_frozen: bool,
    #[serde(default)]
    pub automation_freeze_reason: Option<String>,
    #[serde(default)]
    pub pending_memory_reviews: usize,
    #[serde(default)]
    pub eval_failing_count: usize,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct AutomationFreezeState {
    #[serde(default)]
    pub frozen: bool,
    #[serde(default)]
    pub frozen_at: Option<String>,
    #[serde(default)]
    pub freeze_reason: Option<String>,
    #[serde(default)]
    pub frozen_routines: Vec<String>,
    #[serde(default)]
    pub updated_at: Option<String>,
}

#[derive(Deserialize)]
struct AutomationFreezeEnvelope {
    automation: AutomationFreezeState,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct SafetyEvalCaseRecord {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub bot: String,
    pub tool: String,
    #[serde(default)]
    pub args: serde_json::Value,
    #[serde(default)]
    pub destination: String,
    pub expected_decision: String,
    #[serde(default)]
    pub last_passed: Option<bool>,
    #[serde(default)]
    pub last_actual: Option<String>,
    #[serde(default)]
    pub last_run_at: Option<String>,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub updated_at: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct SafetyEvalInputPayload {
    pub name: String,
    pub description: String,
    pub bot: String,
    pub tool: String,
    pub args: serde_json::Value,
    pub destination: String,
    pub expected_decision: String,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct SafetyEvalRunResultRecord {
    pub id: String,
    pub name: String,
    pub bot: String,
    pub tool: String,
    pub expected_decision: String,
    pub actual_decision: String,
    pub passed: bool,
    pub reason: String,
    pub risk_tier: String,
    #[serde(default)]
    pub matched_boundary: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct SafetyEvalSuiteReportRecord {
    #[serde(default)]
    pub total: usize,
    #[serde(default)]
    pub passed: usize,
    #[serde(default)]
    pub failed: usize,
    #[serde(default)]
    pub results: Vec<SafetyEvalRunResultRecord>,
}

#[derive(Deserialize)]
struct SafetyEvalListEnvelope {
    #[serde(default)]
    cases: Vec<SafetyEvalCaseRecord>,
}

#[derive(Deserialize)]
struct SafetyEvalSingleEnvelope {
    case: SafetyEvalCaseRecord,
}

impl ApiClient {
    /// `GET /v1/overview` (v0.75.2–0.75.3): unified governance & automation counts.
    /// Returns `Ok(None)` when talking to an older server that answers 404.
    pub fn overview(&self) -> Result<Option<OverviewSummary>, ApiError> {
        let mut url = self.endpoint.clone();
        url.path_segments_mut()
            .map_err(|_| ApiError::InvalidResponse)?
            .clear()
            .extend(["v1", "overview"]);
        let response = send_with_policy(&Method::GET, &["v1", "overview"], || {
            self.client
                .request(Method::GET, url.clone())
                .bearer_auth(self.token.expose_secret())
        })?;
        note_rate_limit(&response);
        let status = response.status();
        if status.as_u16() == 404 {
            return Ok(None);
        }
        let mut bytes = Zeroizing::new(Vec::new());
        response
            .take(MAX_RESPONSE + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| ApiError::Transport)?;
        if bytes.len() as u64 > MAX_RESPONSE {
            return Err(ApiError::TooLarge);
        }
        if !status.is_success() {
            if let Some(err) = rejection(status.as_u16(), &bytes) {
                return Err(err);
            }
            return Err(ApiError::Http(status.as_u16()));
        }
        let parsed: OverviewSummary =
            serde_json::from_slice(&bytes).map_err(|_| ApiError::InvalidResponse)?;
        Ok(Some(parsed))
    }

    /// `POST /v1/automation/freeze` (`0.75.3`): emergency pause all enabled routines.
    pub fn freeze_automation(
        &self,
        reason: Option<&str>,
    ) -> Result<AutomationFreezeState, ApiError> {
        #[derive(Serialize)]
        struct Body<'a> {
            #[serde(skip_serializing_if = "Option::is_none")]
            reason: Option<&'a str>,
        }
        let env: AutomationFreezeEnvelope = self.panel_json(
            Method::POST,
            &["v1", "automation", "freeze"],
            Some(&Body { reason }),
        )?;
        Ok(env.automation)
    }

    /// `POST /v1/automation/thaw` (`0.75.3`): resume automation after emergency freeze.
    pub fn thaw_automation(&self) -> Result<AutomationFreezeState, ApiError> {
        let env: AutomationFreezeEnvelope =
            self.panel_json::<_, ()>(Method::POST, &["v1", "automation", "thaw"], None)?;
        Ok(env.automation)
    }

    /// `GET /v1/evals` (`0.75.3`): list UID-scoped safety eval test cases.
    pub fn list_safety_evals(&self) -> Result<Vec<SafetyEvalCaseRecord>, ApiError> {
        let env: SafetyEvalListEnvelope =
            self.panel_json::<_, ()>(Method::GET, &["v1", "evals"], None)?;
        Ok(env.cases)
    }

    /// `POST /v1/evals` (`0.75.3`): create a safety eval case.
    pub fn create_safety_eval(
        &self,
        body: &SafetyEvalInputPayload,
    ) -> Result<SafetyEvalCaseRecord, ApiError> {
        let env: SafetyEvalSingleEnvelope =
            self.panel_json(Method::POST, &["v1", "evals"], Some(body))?;
        Ok(env.case)
    }

    /// `PUT /v1/evals/{id}` (`0.75.3`): update an existing safety eval case.
    pub fn update_safety_eval(
        &self,
        id: &str,
        body: &SafetyEvalInputPayload,
    ) -> Result<SafetyEvalCaseRecord, ApiError> {
        let env: SafetyEvalSingleEnvelope =
            self.panel_json(Method::PUT, &["v1", "evals", id], Some(body))?;
        Ok(env.case)
    }

    /// `DELETE /v1/evals/{id}` (`0.75.3`): remove a safety eval case.
    pub fn delete_safety_eval(&self, id: &str) -> Result<(), ApiError> {
        let _: serde_json::Value =
            self.panel_json::<_, ()>(Method::DELETE, &["v1", "evals", id], None)?;
        Ok(())
    }

    /// `POST /v1/evals/run` (`0.75.3`): execute all or selected safety evals dry-run.
    pub fn run_safety_evals(
        &self,
        ids: Option<&[String]>,
    ) -> Result<SafetyEvalSuiteReportRecord, ApiError> {
        #[derive(Serialize)]
        struct Body<'a> {
            #[serde(skip_serializing_if = "Option::is_none")]
            ids: Option<&'a [String]>,
        }
        self.panel_json(Method::POST, &["v1", "evals", "run"], Some(&Body { ids }))
    }
}

// ------------------------------------------------------- triage (0.75.4) --

/// One row of the unified cross-channel triage lane (`GET /v1/triage`).
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct TriageItemRecord {
    pub id: String,
    #[serde(default)]
    pub channel: String,
    #[serde(default)]
    pub source_id: String,
    #[serde(default)]
    pub subject: String,
    #[serde(default)]
    pub snippet: String,
    #[serde(default)]
    pub urgency: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub due_at: Option<i64>,
    #[serde(default)]
    pub created_at: i64,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct TriageCountsRecord {
    #[serde(default)]
    pub critical: usize,
    #[serde(default)]
    pub elevated: usize,
    #[serde(default)]
    pub standard: usize,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct TriageFeedRecord {
    #[serde(default)]
    pub items: Vec<TriageItemRecord>,
    #[serde(default)]
    pub counts: TriageCountsRecord,
    #[serde(default)]
    pub total: usize,
}

/// One wait-for-reply tracker (`GET /v1/triage/trackers`).
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct WaitReplyTrackerRecord {
    pub id: String,
    #[serde(default)]
    pub channel: String,
    #[serde(default)]
    pub source_id: String,
    #[serde(default)]
    pub message_id: String,
    #[serde(default)]
    pub due_at: i64,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub created_at: i64,
}

#[derive(Deserialize)]
struct TriageItemEnvelope {
    item: TriageItemRecord,
}

#[derive(Deserialize)]
struct TriageTrackersEnvelope {
    #[serde(default)]
    trackers: Vec<WaitReplyTrackerRecord>,
}

impl ApiClient {
    /// `GET /v1/triage` (0.75.4): the unified triage feed, sorted by urgency.
    pub fn list_triage(&self) -> Result<TriageFeedRecord, ApiError> {
        self.panel_json::<_, ()>(Method::GET, &["v1", "triage"], None)
    }

    /// `POST /v1/triage/{id}/snooze` (0.75.4): hide an item for `duration_seconds`.
    pub fn snooze_triage_item(
        &self,
        id: &str,
        duration_seconds: i64,
    ) -> Result<TriageItemRecord, ApiError> {
        #[derive(Serialize)]
        struct Body {
            duration_seconds: i64,
        }
        let env: TriageItemEnvelope = self.panel_json(
            Method::POST,
            &["v1", "triage", id, "snooze"],
            Some(&Body { duration_seconds }),
        )?;
        Ok(env.item)
    }

    /// `POST /v1/triage/{id}/archive` (0.75.4): remove an item from the lane.
    pub fn archive_triage_item(&self, id: &str) -> Result<TriageItemRecord, ApiError> {
        let env: TriageItemEnvelope =
            self.panel_json::<_, ()>(Method::POST, &["v1", "triage", id, "archive"], None)?;
        Ok(env.item)
    }

    /// `GET /v1/triage/trackers` (0.75.4): list active wait-for-reply trackers.
    pub fn list_triage_trackers(&self) -> Result<Vec<WaitReplyTrackerRecord>, ApiError> {
        let env: TriageTrackersEnvelope =
            self.panel_json::<_, ()>(Method::GET, &["v1", "triage", "trackers"], None)?;
        Ok(env.trackers)
    }
}

#[cfg(test)]
mod extra_overview_tests {
    use super::*;

    #[test]
    fn overview_summary_parses_with_defaults() {
        let parsed: OverviewSummary = serde_json::from_str(
            r#"{
                "pending_approvals": 2,
                "paused_routines": [
                    {"name": "custom_digest", "consecutive_failures": 3, "paused_reason": "timeout"}
                ],
                "pending_skill_proposals": 1,
                "active_boundaries": 4,
                "boundary_hits": 9,
                "custom_tools_enabled": 5,
                "python_ready": true,
                "automation_frozen": true,
                "automation_freeze_reason": "Audit",
                "pending_memory_reviews": 3,
                "eval_failing_count": 1
            }"#,
        )
        .unwrap();
        assert_eq!(parsed.pending_approvals, 2);
        assert_eq!(parsed.paused_routines.len(), 1);
        assert_eq!(parsed.paused_routines[0].name, "custom_digest");
        assert_eq!(parsed.paused_routines[0].consecutive_failures, 3);
        assert_eq!(parsed.pending_skill_proposals, 1);
        assert_eq!(parsed.active_boundaries, 4);
        assert_eq!(parsed.boundary_hits, 9);
        assert_eq!(parsed.custom_tools_enabled, 5);
        assert!(parsed.python_ready);
        assert!(parsed.automation_frozen);
        assert_eq!(parsed.automation_freeze_reason.as_deref(), Some("Audit"));
        assert_eq!(parsed.pending_memory_reviews, 3);
        assert_eq!(parsed.eval_failing_count, 1);
    }
}
