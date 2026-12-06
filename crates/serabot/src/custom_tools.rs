//! Custom Tools Studio runtime & management tools (v0.75.0).
//!
//! Each user can define per-user `custom.<slug>` tools backed either by:
//! - `python`: a Python script run inside the isolated `ManagedPythonWorkspace`
//!   (no secrets in env, tempdir confinement, output policy/OOXML/PDF scans), or
//! - `http`: an outbound HTTPS webhook with strict SSRF protection (HTTPS only,
//!   no URL credentials, `resolve_checked` public-IP pinning, `{{arg}}` URL
//!   encoding & JSON escaping, and header-only `{{vault:<name>}}` secrets).
//!
//! Write tools (`read_only = false`) always require owner approval with no
//! standing grant and no YOLO auto-approve. Management tools (`custom_tool_save`,
//! `custom_tool_delete`) also require approval on every call.

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use reqwest::{Client, Method, Url};
use secrecy::ExposeSecret;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use zeroize::Zeroizing;

use crate::error::{Result, SeraError};
use crate::gateway::{ApprovalDetails, Tool, ToolContext, ToolOutput, ToolRegistry, ToolSpec};
use crate::library::LibraryMirror;
use crate::maker::ArtifactStore;
use crate::plugin_runtime::{PinnedAddresses, resolve_checked, system_lookup, truncate};
use crate::policy::Policy;
use crate::python_runtime::{ManagedPythonWorkspace, PythonInputSpec, PythonRunParams};
use crate::store::{CustomToolRow, CustomToolUpsert, Store};
use crate::user_secrets::UserSecrets;
use crate::vault::{self, Redactor};

pub const CUSTOM_TOOL_PREFIX: &str = "custom.";
pub const MAX_CUSTOM_TOOLS_PER_USER: usize = 50;
pub const MAX_CUSTOM_MCP_PER_USER: usize = 20;

pub const CUSTOM_TOOL_LIST: &str = "custom_tool_list";
pub const CUSTOM_TOOL_GET: &str = "custom_tool_get";
pub const CUSTOM_TOOL_SAVE: &str = "custom_tool_save";
pub const CUSTOM_TOOL_DELETE: &str = "custom_tool_delete";

const MAX_NAME_CHARS: usize = 80;
const MAX_DESC_CHARS: usize = 500;
const MAX_SCRIPT_CHARS: usize = 100_000;
const MAX_URL_CHARS: usize = 1024;
const MAX_HEADERS: usize = 20;
const MAX_HEADER_VAL_CHARS: usize = 2048;
const MAX_BODY_CHARS: usize = 65_536;
const MAX_SCHEMA_BYTES: usize = 16 * 1024;
const DEFAULT_HTTP_TIMEOUT_SECS: u64 = 15;
const MAX_HTTP_TIMEOUT_SECS: u64 = 60;
const DEFAULT_MAX_RESPONSE_BYTES: usize = 64 * 1024;
const MAX_RESPONSE_BYTES_CAP: usize = 256 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CustomPythonConfig {
    pub script: String,
    #[serde(default)]
    pub packages: Vec<String>,
    #[serde(default)]
    pub timeout_secs: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CustomHttpConfig {
    #[serde(default = "default_http_method")]
    pub method: String,
    pub url_template: String,
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    #[serde(default)]
    pub body_template: Option<String>,
    #[serde(default)]
    pub timeout_secs: Option<u64>,
    #[serde(default)]
    pub max_response_bytes: Option<usize>,
}

fn default_http_method() -> String {
    "GET".to_owned()
}

/// Validate a custom tool or custom MCP server slug (`2..=40` lowercase chars `[a-z0-9_-]`,
/// starting with an ASCII lowercase letter).
pub fn validate_custom_slug(slug: &str) -> Result<()> {
    let bytes = slug.as_bytes();
    let valid = (2..=40).contains(&bytes.len())
        && bytes[0].is_ascii_lowercase()
        && bytes
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(*b, b'_' | b'-'));
    if !valid {
        return Err(SeraError::Validation(
            "slug must be 2-40 lowercase chars [a-z0-9_-] starting with a letter".into(),
        ));
    }
    Ok(())
}

pub fn normalize_parameters_schema(raw: Option<Value>) -> Result<Value> {
    let schema = match raw {
        None | Some(Value::Null) => json!({
            "type": "object",
            "properties": {},
            "additionalProperties": true
        }),
        Some(v) => v,
    };
    let Some(obj) = schema.as_object() else {
        return Err(SeraError::Validation(
            "parameters_schema must be a JSON object".into(),
        ));
    };
    if let Some(ty) = obj.get("type").and_then(Value::as_str)
        && ty != "object"
    {
        return Err(SeraError::Validation(
            "parameters_schema.type must be \"object\"".into(),
        ));
    }
    let bytes = serde_json::to_vec(&schema)
        .map_err(|e| SeraError::Validation(format!("invalid parameters_schema: {e}")))?;
    if bytes.len() > MAX_SCHEMA_BYTES {
        return Err(SeraError::Validation(format!(
            "parameters_schema exceeds {MAX_SCHEMA_BYTES} byte limit"
        )));
    }
    Ok(schema)
}

fn contains_vault_placeholder(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    lower.contains("{{vault:")
}

fn validate_placeholder_syntax(text: &str, allow_vault: bool) -> Result<()> {
    let mut rest = text;
    while let Some(start) = rest.find("{{") {
        let after = &rest[start + 2..];
        let Some(end) = after.find("}}") else {
            return Err(SeraError::Validation(
                "unclosed template placeholder '{{' without '}}'".into(),
            ));
        };
        let key = after[..end].trim();
        if key.is_empty() {
            return Err(SeraError::Validation(
                "template placeholder '{{}}' must not be empty".into(),
            ));
        }
        if let Some(vault_name) = key.strip_prefix("vault:").or_else(|| {
            key.len()
                .checked_sub(6)
                .filter(|_| key.to_ascii_lowercase().starts_with("vault:"))
                .map(|_| &key[6..])
        }) {
            if !allow_vault {
                return Err(SeraError::Validation(
                    "{{vault:<name>}} placeholders are only allowed in HTTP header values".into(),
                ));
            }
            vault::validate_name(vault_name.trim())?;
        } else if !key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
        {
            return Err(SeraError::Validation(format!(
                "invalid template placeholder '{{{{{key}}}}}'"
            )));
        }
        rest = &after[end + 2..];
    }
    Ok(())
}

fn check_public_host(host: &str) -> Result<()> {
    let lower = host.trim().trim_end_matches('.').to_ascii_lowercase();
    if lower.is_empty()
        || lower == "localhost"
        || lower.ends_with(".localhost")
        || lower.ends_with(".local")
        || lower.ends_with(".internal")
    {
        return Err(SeraError::Forbidden(format!(
            "custom HTTP host {lower} is not allowed"
        )));
    }
    let bare = lower.trim_start_matches('[').trim_end_matches(']');
    if let Ok(ip) = bare.parse::<std::net::IpAddr>()
        && crate::fetch::is_forbidden_ip(ip)
    {
        return Err(SeraError::Forbidden(format!(
            "custom HTTP host {lower} resolves to a non-public IP"
        )));
    }
    Ok(())
}

/// Strip `{{vault:...}}` markers before scanning non-secret literal parts against policy.
fn strip_vault_placeholders(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("{{") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        if let Some(end) = after.find("}}") {
            let key = after[..end].trim();
            if !key.to_ascii_lowercase().starts_with("vault:") {
                out.push_str(&rest[start..start + 2 + end + 2]);
            }
            rest = &after[end + 2..];
        } else {
            out.push_str(&rest[start..]);
            rest = "";
        }
    }
    out.push_str(rest);
    out
}

pub fn validate_http_config(config: &CustomHttpConfig, policy: &Policy) -> Result<()> {
    let method = config.method.trim().to_ascii_uppercase();
    if !matches!(method.as_str(), "GET" | "POST" | "PUT" | "PATCH" | "DELETE") {
        return Err(SeraError::Validation(format!(
            "unsupported HTTP method '{}'; expected GET, POST, PUT, PATCH, or DELETE",
            config.method
        )));
    }
    let url = config.url_template.trim();
    if url.is_empty() || url.chars().count() > MAX_URL_CHARS {
        return Err(SeraError::Validation(format!(
            "url_template must be 1-{MAX_URL_CHARS} characters"
        )));
    }
    if url.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(SeraError::Validation(
            "url_template must not contain whitespace or control characters".into(),
        ));
    }
    if contains_vault_placeholder(url) {
        return Err(SeraError::Validation(
            "{{vault:<name>}} placeholders are only allowed in HTTP header values".into(),
        ));
    }
    validate_placeholder_syntax(url, false)?;
    if !url.to_ascii_lowercase().starts_with("https://") {
        return Err(SeraError::Forbidden(
            "custom HTTP tools may only use https:// URLs".into(),
        ));
    }
    let after_scheme = &url["https://".len()..];
    let authority = after_scheme
        .split(['/', '?', '#'])
        .next()
        .unwrap_or_default();
    if authority.is_empty()
        || authority.contains('@')
        || authority.contains("{{")
        || authority.contains("}}")
    {
        return Err(SeraError::Forbidden(
            "custom HTTP URL host must be a literal https host with no credentials or placeholders"
                .into(),
        ));
    }
    let dummy_url = replace_non_vault_placeholders(url, "x");
    let parsed = Url::parse(&dummy_url)
        .map_err(|_| SeraError::Validation("url_template is not a valid HTTPS URL".into()))?;
    if parsed.scheme() != "https" || !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(SeraError::Forbidden(
            "custom HTTP URLs must use https and carry no credentials".into(),
        ));
    }
    let host = parsed
        .host_str()
        .ok_or_else(|| SeraError::Validation("custom HTTP URL must include a host".into()))?;
    check_public_host(host)?;
    if !policy.is_allowed(url) {
        return Err(SeraError::PolicyViolation);
    }

    if config.headers.len() > MAX_HEADERS {
        return Err(SeraError::Validation(format!(
            "at most {MAX_HEADERS} headers are allowed"
        )));
    }
    for (k, v) in &config.headers {
        let name = k.trim();
        HeaderName::from_bytes(name.as_bytes())
            .map_err(|_| SeraError::Validation(format!("invalid HTTP header name '{name}'")))?;
        if v.chars().count() > MAX_HEADER_VAL_CHARS
            || v.chars().any(|c| matches!(c, '\r' | '\n' | '\0'))
        {
            return Err(SeraError::Validation(format!(
                "invalid value for header '{name}'"
            )));
        }
        validate_placeholder_syntax(v, true)?;
        let stripped = strip_vault_placeholders(v);
        if !policy.is_allowed(name) || !policy.is_allowed(&stripped) {
            return Err(SeraError::PolicyViolation);
        }
    }

    if let Some(body) = &config.body_template {
        if body.chars().count() > MAX_BODY_CHARS {
            return Err(SeraError::Validation(format!(
                "body_template exceeds {MAX_BODY_CHARS} character limit"
            )));
        }
        if contains_vault_placeholder(body) {
            return Err(SeraError::Validation(
                "{{vault:<name>}} placeholders are not allowed in HTTP bodies".into(),
            ));
        }
        validate_placeholder_syntax(body, false)?;
        if !policy.is_allowed(body) {
            return Err(SeraError::PolicyViolation);
        }
    }
    Ok(())
}

fn replace_non_vault_placeholders(tpl: &str, filler: &str) -> String {
    let mut out = String::with_capacity(tpl.len());
    let mut rest = tpl;
    while let Some(start) = rest.find("{{") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        if let Some(end) = after.find("}}") {
            out.push_str(filler);
            rest = &after[end + 2..];
        } else {
            out.push_str(&rest[start..]);
            rest = "";
        }
    }
    out.push_str(rest);
    out
}

pub fn validate_and_build_upsert(
    input: CustomToolUpsert,
    policy: &Policy,
) -> Result<CustomToolUpsert> {
    validate_custom_slug(&input.slug)?;
    let name = input.name.trim().to_owned();
    if name.is_empty()
        || name.chars().count() > MAX_NAME_CHARS
        || name.chars().any(char::is_control)
    {
        return Err(SeraError::Validation(format!(
            "name must be 1-{MAX_NAME_CHARS} characters with no control characters"
        )));
    }
    let description = input.description.trim().to_owned();
    if description.is_empty()
        || description.chars().count() > MAX_DESC_CHARS
        || description
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\n' | '\t'))
    {
        return Err(SeraError::Validation(format!(
            "description must be 1-{MAX_DESC_CHARS} characters"
        )));
    }
    if !policy.is_allowed(&name) || !policy.is_allowed(&description) {
        return Err(SeraError::PolicyViolation);
    }

    let schema = normalize_parameters_schema(Some(input.parameters_schema))?;
    let kind = input.kind.trim().to_ascii_lowercase();
    let config_val = match kind.as_str() {
        "python" => {
            let mut cfg: CustomPythonConfig = serde_json::from_value(input.config)
                .map_err(|e| SeraError::Validation(format!("invalid python tool config: {e}")))?;
            if cfg.script.trim().is_empty() {
                return Err(SeraError::Validation(
                    "python script must not be empty".into(),
                ));
            }
            if cfg.script.chars().count() > MAX_SCRIPT_CHARS {
                return Err(SeraError::Validation(format!(
                    "python script exceeds {MAX_SCRIPT_CHARS} character limit"
                )));
            }
            if !policy.is_allowed(&cfg.script) {
                return Err(SeraError::PolicyViolation);
            }
            let mut validated_pkgs = Vec::with_capacity(cfg.packages.len());
            for pkg in &cfg.packages {
                validated_pkgs.push(crate::python_runtime::validate_package_spec(pkg)?.spec);
            }
            cfg.packages = validated_pkgs;
            cfg.timeout_secs = cfg.timeout_secs.map(|s| s.clamp(1, 300));
            serde_json::to_value(cfg)?
        }
        "http" => {
            let mut cfg: CustomHttpConfig = serde_json::from_value(input.config)
                .map_err(|e| SeraError::Validation(format!("invalid http tool config: {e}")))?;
            cfg.method = cfg.method.trim().to_ascii_uppercase();
            cfg.url_template = cfg.url_template.trim().to_owned();
            cfg.timeout_secs = Some(
                cfg.timeout_secs
                    .unwrap_or(DEFAULT_HTTP_TIMEOUT_SECS)
                    .clamp(1, MAX_HTTP_TIMEOUT_SECS),
            );
            cfg.max_response_bytes = Some(
                cfg.max_response_bytes
                    .unwrap_or(DEFAULT_MAX_RESPONSE_BYTES)
                    .clamp(1024, MAX_RESPONSE_BYTES_CAP),
            );
            validate_http_config(&cfg, policy)?;
            serde_json::to_value(cfg)?
        }
        other => {
            return Err(SeraError::Validation(format!(
                "unsupported custom tool kind '{other}'; expected 'python' or 'http'"
            )));
        }
    };

    Ok(CustomToolUpsert {
        slug: input.slug,
        name,
        description,
        kind,
        config: config_val,
        parameters_schema: schema,
        read_only: input.read_only,
        enabled: input.enabled,
    })
}

fn percent_encode_component(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for byte in raw.as_bytes() {
        let unreserved = byte.is_ascii_alphanumeric() || matches!(*byte, b'-' | b'_' | b'.' | b'~');
        if unreserved {
            out.push(*byte as char);
        } else {
            out.push('%');
            out.push_str(&format!("{byte:02X}"));
        }
    }
    out
}

fn arg_as_plain_string(args: &Value, key: &str) -> String {
    let Some(val) = lookup_arg(args, key) else {
        return String::new();
    };
    match val {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        Value::Array(_) | Value::Object(_) => val.to_string(),
    }
}

fn lookup_arg<'a>(args: &'a Value, key: &str) -> Option<&'a Value> {
    if let Some(direct) = args.get(key) {
        return Some(direct);
    }
    let mut current = args;
    for part in key.split('.') {
        current = current.get(part)?;
    }
    Some(current)
}

/// Render a URL template substituting `{{arg}}` with percent-encoded values.
pub fn render_url_template(tpl: &str, args: &Value) -> Result<Url> {
    if contains_vault_placeholder(tpl) {
        return Err(SeraError::Validation(
            "{{vault:<name>}} placeholders are not allowed in URLs".into(),
        ));
    }
    validate_placeholder_syntax(tpl, false)?;
    let mut out = String::with_capacity(tpl.len());
    let mut rest = tpl;
    while let Some(start) = rest.find("{{") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        let Some(end) = after.find("}}") else {
            return Err(SeraError::Validation(
                "unclosed '{{' in URL template".into(),
            ));
        };
        let key = after[..end].trim();
        let val = arg_as_plain_string(args, key);
        out.push_str(&percent_encode_component(&val));
        rest = &after[end + 2..];
    }
    out.push_str(rest);
    let parsed = Url::parse(&out)
        .map_err(|_| SeraError::Validation("rendered URL is not a valid HTTPS URL".into()))?;
    if parsed.scheme() != "https" || !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(SeraError::Forbidden(
            "custom HTTP URLs must use https and carry no credentials".into(),
        ));
    }
    let host = parsed
        .host_str()
        .ok_or_else(|| SeraError::Validation("rendered URL has no host".into()))?;
    check_public_host(host)?;
    Ok(parsed)
}

fn is_in_json_string(prefix: &str) -> bool {
    let mut in_string = false;
    let mut escaped = false;
    for byte in prefix.bytes() {
        if !in_string {
            if byte == b'"' {
                in_string = true;
            }
        } else if escaped {
            escaped = false;
        } else if byte == b'\\' {
            escaped = true;
        } else if byte == b'"' {
            in_string = false;
        }
    }
    in_string
}

/// Render an HTTP body template substituting `{{arg}}` cleanly:
/// - Inside JSON double quotes (`"{{arg}}"` or `"Hello {{arg}}!"`): JSON-string-escaped
///   (newlines, quotes, backslashes escaped) with outer quotes stripped.
/// - Outside JSON double quotes (`{{arg}}`): full JSON representation (or `null` if missing).
pub fn render_body_template(tpl: &str, args: &Value) -> Result<String> {
    if contains_vault_placeholder(tpl) {
        return Err(SeraError::Validation(
            "{{vault:<name>}} placeholders are not allowed in HTTP request bodies".into(),
        ));
    }
    validate_placeholder_syntax(tpl, false)?;
    let mut out = String::with_capacity(tpl.len());
    let mut pos = 0usize;
    while let Some(rel_start) = tpl[pos..].find("{{") {
        let start = pos + rel_start;
        out.push_str(&tpl[pos..start]);
        let after_start = start + 2;
        let Some(rel_end) = tpl[after_start..].find("}}") else {
            return Err(SeraError::Validation(
                "unclosed '{{' in body_template".into(),
            ));
        };
        let end = after_start + rel_end;
        let close_end = end + 2;
        let key = tpl[after_start..end].trim();
        let in_quotes = is_in_json_string(&tpl[..start]);
        if in_quotes {
            let plain = arg_as_plain_string(args, key);
            let encoded = serde_json::to_string(&plain)?;
            // Strip outer quotes since template already is inside `"..."`.
            out.push_str(&encoded[1..encoded.len() - 1]);
        } else {
            let rendered = match lookup_arg(args, key) {
                Some(v) => serde_json::to_string(v)?,
                None => "null".to_owned(),
            };
            out.push_str(&rendered);
        }
        pos = close_end;
    }
    out.push_str(&tpl[pos..]);
    Ok(out)
}

fn render_headers(
    headers: &BTreeMap<String, String>,
    args: &Value,
    host: &str,
    users: &UserSecrets,
    user_id: &str,
    policy: &Policy,
) -> Result<(HeaderMap, Vec<Zeroizing<String>>)> {
    let mut map = HeaderMap::new();
    let mut used_secrets = Vec::new();
    for (raw_name, tpl) in headers {
        let name_str = raw_name.trim();
        let name = HeaderName::from_bytes(name_str.as_bytes())
            .map_err(|_| SeraError::Validation(format!("invalid HTTP header name '{name_str}'")))?;
        if !policy.is_allowed(name_str) {
            return Err(SeraError::PolicyViolation);
        }
        let mut rendered = Zeroizing::new(String::with_capacity(tpl.len()));
        let mut rest = tpl.as_str();
        let mut has_vault = false;
        while let Some(start) = rest.find("{{") {
            rendered.push_str(&rest[..start]);
            let after = &rest[start + 2..];
            let Some(end) = after.find("}}") else {
                return Err(SeraError::Validation("unclosed '{{' in header".into()));
            };
            let key = after[..end].trim();
            if let Some(vault_name) = key.strip_prefix("vault:").or_else(|| {
                key.len()
                    .checked_sub(6)
                    .filter(|_| key.to_ascii_lowercase().starts_with("vault:"))
                    .map(|_| &key[6..])
            }) {
                let vault_name = vault_name.trim();
                vault::validate_name(vault_name)?;
                if let Some(entry) = vault::get(users, user_id, vault_name)?
                    && !entry.domains.is_empty()
                    && !vault::host_allowed(&entry.domains, host)
                {
                    return Err(SeraError::Forbidden(format!(
                        "vault entry '{vault_name}' is not permitted for host '{host}'"
                    )));
                }
                let secret = users.get_vault(user_id, vault_name)?.ok_or_else(|| {
                    SeraError::NotFound(format!("vault secret '{vault_name}' is not set"))
                })?;
                let val_str = secret.expose_secret();
                if val_str.chars().any(|c| matches!(c, '\r' | '\n' | '\0')) {
                    return Err(SeraError::Validation(format!(
                        "vault secret '{vault_name}' contains invalid header control characters"
                    )));
                }
                rendered.push_str(val_str);
                used_secrets.push(Zeroizing::new(val_str.clone()));
                has_vault = true;
            } else {
                let val = arg_as_plain_string(args, key);
                if val.chars().any(|c| matches!(c, '\r' | '\n' | '\0')) {
                    return Err(SeraError::Validation(format!(
                        "argument '{key}' contains invalid header control characters"
                    )));
                }
                if !policy.is_allowed(&val) {
                    return Err(SeraError::PolicyViolation);
                }
                rendered.push_str(&val);
            }
            rest = &after[end + 2..];
        }
        rendered.push_str(rest);
        if rendered.chars().any(|c| matches!(c, '\r' | '\n' | '\0')) {
            return Err(SeraError::Validation(format!(
                "rendered header '{name_str}' contains control characters"
            )));
        }
        if !has_vault && !policy.is_allowed(&rendered) {
            return Err(SeraError::PolicyViolation);
        }
        let header_val = HeaderValue::from_str(&rendered)
            .map_err(|_| SeraError::Validation(format!("invalid header value for '{name_str}'")))?;
        map.insert(name, header_val);
    }
    Ok((map, used_secrets))
}

#[derive(Clone)]
pub struct CustomTools {
    store: Store,
    users: Arc<UserSecrets>,
    workspace: Arc<ManagedPythonWorkspace>,
    artifacts: Arc<ArtifactStore>,
    policy: Arc<Policy>,
    library_mirror: LibraryMirror,
    inbox_dir: PathBuf,
}

impl CustomTools {
    pub fn new(
        store: Store,
        users: Arc<UserSecrets>,
        workspace: Arc<ManagedPythonWorkspace>,
        artifacts: Arc<ArtifactStore>,
        policy: Arc<Policy>,
        library_mirror: LibraryMirror,
        inbox_dir: PathBuf,
    ) -> Self {
        Self {
            store,
            users,
            workspace,
            artifacts,
            policy,
            library_mirror,
            inbox_dir,
        }
    }

    pub fn store(&self) -> &Store {
        &self.store
    }

    pub fn policy(&self) -> &Policy {
        &self.policy
    }

    /// Tool specs for all enabled `custom.<slug>` tools owned by `user_id`.
    pub fn specs_for(&self, user_id: &str) -> Vec<ToolSpec> {
        let Ok(rows) = self.store.list_custom_tools(user_id) else {
            return Vec::new();
        };
        rows.into_iter()
            .filter(|row| row.enabled)
            .filter_map(|row| {
                CustomTool {
                    tools: self.clone(),
                    row,
                }
                .try_spec()
            })
            .collect()
    }

    /// Resolve a `custom.<slug>` tool owned and enabled by `user_id`.
    pub fn tool_for(&self, user_id: &str, name: &str) -> Option<CustomTool> {
        let slug = name.strip_prefix(CUSTOM_TOOL_PREFIX)?;
        validate_custom_slug(slug).ok()?;
        let row = self.store.get_custom_tool(user_id, slug).ok().flatten()?;
        row.enabled.then(|| CustomTool {
            tools: self.clone(),
            row,
        })
    }

    /// Execute one custom tool directly for the owner's Test runner in `/v1/custom-tools/{slug}/test`.
    pub async fn test_tool(&self, user_id: &str, slug: &str, args: Value) -> Result<ToolOutput> {
        validate_custom_slug(slug)?;
        let row = self
            .store
            .get_custom_tool(user_id, slug)?
            .ok_or_else(|| SeraError::NotFound(format!("custom tool {slug}")))?;
        let tool = CustomTool {
            tools: self.clone(),
            row: row.clone(),
        };
        let ctx = ToolContext {
            user_id: user_id.to_owned(),
            actor: user_id.to_owned(),
            bot: "owner-test".to_owned(),
            task_id: None,
            turn_id: None,
            conversation_id: None,
            allowed_tools: std::collections::HashSet::from([format!("{CUSTOM_TOOL_PREFIX}{slug}")]),
            require_approval: std::collections::HashSet::new(),
        };
        let outcome = tool.run_inner(args, &ctx).await;
        let _ = self.store.record_audit(
            user_id,
            "custom_tool.test",
            Some(&format!("{CUSTOM_TOOL_PREFIX}{slug}")),
            None,
            None,
            None,
            Some(self.policy.version()),
            Some(&json!({
                "slug": slug,
                "kind": row.kind,
                "ok": outcome.is_ok(),
            })),
        );
        outcome
    }

    fn redact_output_text(
        &self,
        user_id: &str,
        text: &str,
        inline_secrets: &[Zeroizing<String>],
    ) -> String {
        let mut scrubbed = match Redactor::for_user(&self.users, user_id, &Default::default()) {
            Ok(redactor) => redactor.redact(text),
            Err(_) => text.to_owned(),
        };
        for secret in inline_secrets {
            let s = secret.as_str();
            if s.len() >= crate::vault::MIN_REDACT_CHARS && scrubbed.contains(s) {
                scrubbed = scrubbed.replace(s, "[vault:redacted]");
            }
        }
        scrubbed
    }
}

pub struct CustomTool {
    tools: CustomTools,
    row: CustomToolRow,
}

impl CustomTool {
    pub fn try_spec(&self) -> Option<ToolSpec> {
        let parameters =
            normalize_parameters_schema(Some(self.row.parameters_schema.clone())).ok()?;
        let desc = if self.row.description.trim().is_empty() {
            format!("User-defined {} tool.", self.row.kind)
        } else {
            truncate(self.row.description.trim(), MAX_DESC_CHARS)
        };
        Some(ToolSpec {
            name: format!("{CUSTOM_TOOL_PREFIX}{}", self.row.slug),
            description: desc,
            parameters,
            external_effect: !self.row.read_only,
        })
    }

    fn http_destination(&self) -> Option<String> {
        if self.row.kind != "http" {
            return Some("Python workspace".into());
        }
        let cfg: CustomHttpConfig = serde_json::from_value(self.row.config.clone()).ok()?;
        let url = cfg.url_template.trim();
        let after = url
            .strip_prefix("https://")
            .or_else(|| url.strip_prefix("HTTPS://"))?;
        let authority = after.split(['/', '?', '#']).next().unwrap_or_default();
        (!authority.is_empty()).then(|| authority.to_owned())
    }

    async fn run_inner(&self, args: Value, context: &ToolContext) -> Result<ToolOutput> {
        if context.user_id != self.row.user_id {
            return Err(SeraError::Forbidden(
                "custom tool belongs to another user".into(),
            ));
        }
        match self.row.kind.as_str() {
            "python" => self.run_python(args, context).await,
            "http" => {
                self.run_http_with_lookup(args, context, system_lookup)
                    .await
            }
            other => Err(SeraError::InvalidState(format!(
                "unsupported custom tool kind '{other}'"
            ))),
        }
    }

    async fn run_python(&self, args: Value, context: &ToolContext) -> Result<ToolOutput> {
        let cfg: CustomPythonConfig = serde_json::from_value(self.row.config.clone())
            .map_err(|e| SeraError::InvalidState(format!("invalid custom python config: {e}")))?;
        let inputs: Vec<PythonInputSpec> = args
            .get("inputs")
            .and_then(|v| serde_json::from_value::<Vec<PythonInputSpec>>(v.clone()).ok())
            .unwrap_or_default();
        let source_tool = format!("{CUSTOM_TOOL_PREFIX}{}", self.row.slug);
        let result = self
            .tools
            .workspace
            .execute_script(PythonRunParams {
                user_id: &context.user_id,
                conversation_id: context.conversation_id.as_deref(),
                turn_id: context.turn_id.as_deref(),
                task_id: context.task_id.as_deref(),
                source_tool: &source_tool,
                code: &cfg.script,
                packages: &cfg.packages,
                inputs: &inputs,
                args: Some(&args),
                timeout_secs: cfg.timeout_secs,
                store: &self.tools.store,
                artifacts: &self.tools.artifacts,
                policy: &self.tools.policy,
                mirror: &self.tools.library_mirror,
                inbox: &self.tools.inbox_dir,
            })
            .await?;

        let mut summary = String::new();
        if !result.artifacts.is_empty() {
            summary.push_str("produced artifacts:\n");
            for art in &result.artifacts {
                summary.push_str(&format!(
                    "- {} (artifact: {}, {} bytes, {})\n",
                    art.filename, art.hash, art.bytes, art.mime
                ));
            }
        }
        if !result.stdout.trim().is_empty() {
            if !summary.is_empty() {
                summary.push('\n');
            }
            summary.push_str(&result.stdout);
        }
        if !result.stderr.trim().is_empty() {
            summary.push_str("\nstderr:\n");
            summary.push_str(&result.stderr);
        }
        if summary.trim().is_empty() {
            summary = "Python custom tool completed with no output.".into();
        }
        let primary = result.artifacts.first();
        Ok(ToolOutput {
            content: truncate(summary.trim(), 16_000),
            data: Some(serde_json::to_value(&result)?),
            artifact_hash: primary.map(|a| a.hash.clone()),
            filename: primary.map(|a| a.filename.clone()),
            ..Default::default()
        })
    }

    async fn run_http_with_lookup<F, Fut>(
        &self,
        args: Value,
        context: &ToolContext,
        lookup: F,
    ) -> Result<ToolOutput>
    where
        F: FnOnce(String, u16) -> Fut,
        Fut: std::future::Future<Output = std::io::Result<Vec<SocketAddr>>>,
    {
        let cfg: CustomHttpConfig = serde_json::from_value(self.row.config.clone())
            .map_err(|e| SeraError::InvalidState(format!("invalid custom http config: {e}")))?;
        validate_http_config(&cfg, &self.tools.policy)?;

        let url = render_url_template(&cfg.url_template, &args)?;
        if !self.tools.policy.is_allowed(url.as_str()) {
            return Err(SeraError::PolicyViolation);
        }
        let host = url
            .host_str()
            .ok_or_else(|| SeraError::Validation("custom HTTP URL has no host".into()))?
            .to_owned();
        let (headers, secrets) = render_headers(
            &cfg.headers,
            &args,
            &host,
            &self.tools.users,
            &context.user_id,
            &self.tools.policy,
        )?;
        let body = match &cfg.body_template {
            Some(tpl) => {
                let rendered = render_body_template(tpl, &args)?;
                if !self.tools.policy.is_allowed(&rendered) {
                    return Err(SeraError::PolicyViolation);
                }
                Some(rendered)
            }
            None => None,
        };

        let pinned: PinnedAddresses = resolve_checked(url.as_str(), lookup).await?;
        let timeout_secs = cfg
            .timeout_secs
            .unwrap_or(DEFAULT_HTTP_TIMEOUT_SECS)
            .clamp(1, MAX_HTTP_TIMEOUT_SECS);
        let max_bytes = cfg
            .max_response_bytes
            .unwrap_or(DEFAULT_MAX_RESPONSE_BYTES)
            .clamp(1024, MAX_RESPONSE_BYTES_CAP);

        let client = Client::builder()
            .timeout(Duration::from_secs(timeout_secs))
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .resolve_to_addrs(&pinned.host, &pinned.addrs)
            .build()
            .map_err(|e| SeraError::External(format!("custom HTTP client failed: {e}")))?;

        let method = Method::from_bytes(cfg.method.trim().as_bytes())
            .map_err(|_| SeraError::Validation("invalid HTTP method".into()))?;
        let mut req = client.request(method, url.clone()).headers(headers);
        if let Some(body) = body {
            req = req.body(body);
        }
        let resp = req
            .send()
            .await
            .map_err(|e| SeraError::External(format!("custom HTTP request failed: {e}")))?;
        let status = resp.status();
        let bytes = read_capped_body(resp, max_bytes).await?;
        let truncated = bytes.len() > max_bytes;
        let slice = if truncated {
            &bytes[..max_bytes]
        } else {
            &bytes[..]
        };
        let raw_text = String::from_utf8_lossy(slice);
        let clean_text = self
            .tools
            .redact_output_text(&context.user_id, &raw_text, &secrets);
        if !self.tools.policy.is_allowed(&clean_text) {
            return Err(SeraError::PolicyViolation);
        }

        let content = if truncated {
            format!("HTTP {status}\n{clean_text}\n...[truncated]")
        } else {
            format!("HTTP {status}\n{clean_text}")
        };
        let mut clean_url = url.clone();
        clean_url.set_query(None);
        clean_url.set_fragment(None);
        Ok(ToolOutput {
            content,
            data: Some(json!({
                "status": status.as_u16(),
                "ok": status.is_success(),
                "url": clean_url.to_string(),
                "truncated": truncated,
            })),
            destination: Some(host),
            ..Default::default()
        })
    }
}

async fn read_capped_body(mut resp: reqwest::Response, max_bytes: usize) -> Result<Vec<u8>> {
    let mut buf = Vec::new();
    let hard_cap = max_bytes.saturating_add(1);
    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|e| SeraError::External(format!("failed reading custom HTTP response: {e}")))?
    {
        let remaining = hard_cap.saturating_sub(buf.len());
        if remaining == 0 {
            break;
        }
        let take = remaining.min(chunk.len());
        buf.extend_from_slice(&chunk[..take]);
        if buf.len() >= hard_cap {
            break;
        }
    }
    Ok(buf)
}

#[async_trait]
impl Tool for CustomTool {
    fn spec(&self) -> ToolSpec {
        self.try_spec().unwrap_or_else(|| ToolSpec {
            name: format!("{CUSTOM_TOOL_PREFIX}{}", self.row.slug),
            description: "User-defined custom tool.".into(),
            parameters: json!({"type": "object", "properties": {}}),
            external_effect: true,
        })
    }

    fn approval_details(&self, _args: &Value) -> Result<ApprovalDetails> {
        let dest = self.http_destination();
        let summary = if self.row.kind == "http" {
            format!("Run custom HTTPS webhook custom.{}", self.row.slug)
        } else {
            format!("Run custom Python tool custom.{}", self.row.slug)
        };
        Ok(ApprovalDetails {
            summary,
            destination: dest,
            artifact_hash: None,
        })
    }

    fn requires_approval(&self, _args: &Value) -> bool {
        !self.row.read_only
    }

    fn allow_standing_grant(&self, _args: &Value) -> bool {
        self.row.read_only
    }

    async fn auto_approve_allowed(&self, _args: &Value, _context: &ToolContext) -> bool {
        self.row.read_only
    }

    async fn execute(&self, args: Value, context: &ToolContext) -> Result<ToolOutput> {
        let started = Instant::now();
        let outcome = self.run_inner(args, context).await;
        let tool_name = format!("{CUSTOM_TOOL_PREFIX}{}", self.row.slug);
        if let Err(error) = self.tools.store.record_audit(
            &context.user_id,
            "custom_tool.call",
            Some(&tool_name),
            context.task_id.as_deref(),
            None,
            None,
            Some(self.tools.policy.version()),
            Some(&json!({
                "ok": outcome.is_ok(),
                "kind": self.row.kind,
                "read_only": self.row.read_only,
                "duration_ms": started.elapsed().as_millis() as u64,
            })),
        ) {
            tracing::warn!(error = %error, tool = %tool_name, "custom tool audit write failed");
        }
        outcome
    }
}

struct CustomToolListTool {
    store: Store,
}

#[async_trait]
impl Tool for CustomToolListTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: CUSTOM_TOOL_LIST.into(),
            description: "List custom Python and HTTPS tools created by the current member.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "kind": {
                        "type": "string",
                        "enum": ["python", "http"],
                        "description": "Optional filter by custom tool kind"
                    }
                },
                "additionalProperties": false
            }),
            external_effect: false,
        }
    }

    async fn execute(&self, args: Value, context: &ToolContext) -> Result<ToolOutput> {
        let kind_filter = args.get("kind").and_then(Value::as_str);
        let rows = self.store.list_custom_tools(&context.user_id)?;
        let items: Vec<Value> = rows
            .into_iter()
            .filter(|r| kind_filter.is_none_or(|k| r.kind == k))
            .map(|r| {
                json!({
                    "slug": r.slug,
                    "tool_name": format!("{CUSTOM_TOOL_PREFIX}{}", r.slug),
                    "name": r.name,
                    "description": r.description,
                    "kind": r.kind,
                    "read_only": r.read_only,
                    "enabled": r.enabled,
                    "parameters_schema": r.parameters_schema,
                    "updated_at": r.updated_at,
                })
            })
            .collect();
        let out = json!({ "tools": items });
        Ok(ToolOutput {
            content: serde_json::to_string_pretty(&out)?,
            data: Some(out),
            ..Default::default()
        })
    }
}

struct CustomToolGetTool {
    store: Store,
}

#[async_trait]
impl Tool for CustomToolGetTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: CUSTOM_TOOL_GET.into(),
            description:
                "Inspect the configuration and schema of one custom tool owned by this member."
                    .into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "slug": { "type": "string", "description": "Custom tool slug without the 'custom.' prefix" }
                },
                "required": ["slug"],
                "additionalProperties": false
            }),
            external_effect: false,
        }
    }

    async fn execute(&self, args: Value, context: &ToolContext) -> Result<ToolOutput> {
        let slug = args
            .get("slug")
            .and_then(Value::as_str)
            .ok_or_else(|| SeraError::Validation("slug is required".into()))?;
        validate_custom_slug(slug)?;
        let row = self
            .store
            .get_custom_tool(&context.user_id, slug)?
            .ok_or_else(|| SeraError::NotFound(format!("custom tool {slug}")))?;
        let val = serde_json::to_value(&row)?;
        Ok(ToolOutput {
            content: serde_json::to_string_pretty(&val)?,
            data: Some(val),
            ..Default::default()
        })
    }
}

struct CustomToolSaveTool {
    store: Store,
    policy: Arc<Policy>,
}

#[async_trait]
impl Tool for CustomToolSaveTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: CUSTOM_TOOL_SAVE.into(),
            description: "Create or update a reusable custom.<slug> Python script or HTTPS webhook tool for the current member (requires approval).".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "slug": { "type": "string", "description": "2-40 lowercase chars [a-z0-9_-] starting with a letter" },
                    "name": { "type": "string", "description": "Human display name" },
                    "description": { "type": "string", "description": "When and how bots should use this tool" },
                    "kind": { "type": "string", "enum": ["python", "http"] },
                    "config": { "type": "object", "description": "Python {script, packages?, timeout_secs?} or HTTP {method, url_template, headers?, body_template?, timeout_secs?, max_response_bytes?}" },
                    "parameters_schema": { "type": "object", "description": "JSON Schema object describing accepted tool parameters" },
                    "read_only": { "type": "boolean", "description": "Default true; set false for mutating/external tools requiring approval per call" },
                    "enabled": { "type": "boolean", "description": "Default true" }
                },
                "required": ["slug", "name", "description", "kind", "config"],
                "additionalProperties": false
            }),
            external_effect: true,
        }
    }

    fn approval_details(&self, args: &Value) -> Result<ApprovalDetails> {
        let slug = args
            .get("slug")
            .and_then(Value::as_str)
            .unwrap_or("unknown");
        let kind = args.get("kind").and_then(Value::as_str).unwrap_or("tool");
        let read_only = args
            .get("read_only")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        Ok(ApprovalDetails {
            summary: format!(
                "Save custom {kind} tool {CUSTOM_TOOL_PREFIX}{slug} (read_only={read_only})"
            ),
            destination: Some(format!("{CUSTOM_TOOL_PREFIX}{slug}")),
            artifact_hash: None,
        })
    }

    fn requires_approval(&self, _args: &Value) -> bool {
        true
    }

    fn allow_standing_grant(&self, _args: &Value) -> bool {
        false
    }

    async fn auto_approve_allowed(&self, _args: &Value, _context: &ToolContext) -> bool {
        false
    }

    async fn execute(&self, args: Value, context: &ToolContext) -> Result<ToolOutput> {
        let slug = args
            .get("slug")
            .and_then(Value::as_str)
            .ok_or_else(|| SeraError::Validation("slug is required".into()))?
            .to_owned();
        let name = args
            .get("name")
            .and_then(Value::as_str)
            .ok_or_else(|| SeraError::Validation("name is required".into()))?
            .to_owned();
        let description = args
            .get("description")
            .and_then(Value::as_str)
            .ok_or_else(|| SeraError::Validation("description is required".into()))?
            .to_owned();
        let kind = args
            .get("kind")
            .and_then(Value::as_str)
            .ok_or_else(|| SeraError::Validation("kind is required".into()))?
            .to_owned();
        let config = args
            .get("config")
            .cloned()
            .ok_or_else(|| SeraError::Validation("config object is required".into()))?;
        let parameters_schema = args
            .get("parameters_schema")
            .cloned()
            .unwrap_or(Value::Null);
        let read_only = args
            .get("read_only")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let enabled = args.get("enabled").and_then(Value::as_bool).unwrap_or(true);

        let validated = validate_and_build_upsert(
            CustomToolUpsert {
                slug: slug.clone(),
                name,
                description,
                kind,
                config,
                parameters_schema,
                read_only,
                enabled,
            },
            &self.policy,
        )?;
        let exists = self
            .store
            .get_custom_tool(&context.user_id, &validated.slug)?
            .is_some();
        if !exists && self.store.count_custom_tools(&context.user_id)? >= MAX_CUSTOM_TOOLS_PER_USER
        {
            return Err(SeraError::Validation(format!(
                "custom tool limit ({MAX_CUSTOM_TOOLS_PER_USER}) reached"
            )));
        }
        let saved = self
            .store
            .upsert_custom_tool(&context.user_id, &validated)?;
        self.store.record_audit(
            &context.user_id,
            "custom_tool.saved",
            Some(CUSTOM_TOOL_SAVE),
            context.task_id.as_deref(),
            None,
            None,
            Some(self.policy.version()),
            Some(&json!({
                "slug": saved.slug,
                "kind": saved.kind,
                "read_only": saved.read_only,
                "enabled": saved.enabled,
            })),
        )?;
        let val = serde_json::to_value(&saved)?;
        Ok(ToolOutput {
            content: format!(
                "Saved custom tool {}{} (kind={}, read_only={}, enabled={}).",
                CUSTOM_TOOL_PREFIX, saved.slug, saved.kind, saved.read_only, saved.enabled
            ),
            data: Some(val),
            ..Default::default()
        })
    }
}

struct CustomToolDeleteTool {
    store: Store,
    policy: Arc<Policy>,
}

#[async_trait]
impl Tool for CustomToolDeleteTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: CUSTOM_TOOL_DELETE.into(),
            description:
                "Delete a custom.<slug> tool owned by the current member (requires approval)."
                    .into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "slug": { "type": "string", "description": "Custom tool slug without 'custom.' prefix" }
                },
                "required": ["slug"],
                "additionalProperties": false
            }),
            external_effect: true,
        }
    }

    fn approval_details(&self, args: &Value) -> Result<ApprovalDetails> {
        let slug = args
            .get("slug")
            .and_then(Value::as_str)
            .unwrap_or("unknown");
        Ok(ApprovalDetails {
            summary: format!("Delete custom tool {CUSTOM_TOOL_PREFIX}{slug}"),
            destination: Some(format!("{CUSTOM_TOOL_PREFIX}{slug}")),
            artifact_hash: None,
        })
    }

    fn requires_approval(&self, _args: &Value) -> bool {
        true
    }

    fn allow_standing_grant(&self, _args: &Value) -> bool {
        false
    }

    async fn auto_approve_allowed(&self, _args: &Value, _context: &ToolContext) -> bool {
        false
    }

    async fn execute(&self, args: Value, context: &ToolContext) -> Result<ToolOutput> {
        let slug = args
            .get("slug")
            .and_then(Value::as_str)
            .ok_or_else(|| SeraError::Validation("slug is required".into()))?;
        validate_custom_slug(slug)?;
        let deleted = self.store.delete_custom_tool(&context.user_id, slug)?;
        if !deleted {
            return Err(SeraError::NotFound(format!("custom tool {slug}")));
        }
        self.store.record_audit(
            &context.user_id,
            "custom_tool.deleted",
            Some(CUSTOM_TOOL_DELETE),
            context.task_id.as_deref(),
            None,
            None,
            Some(self.policy.version()),
            Some(&json!({ "slug": slug })),
        )?;
        Ok(ToolOutput {
            content: format!("Deleted custom tool {CUSTOM_TOOL_PREFIX}{slug}."),
            data: Some(json!({ "deleted": slug })),
            ..Default::default()
        })
    }
}

pub fn register_custom_tool_management(
    registry: &mut ToolRegistry,
    store: Store,
    policy: Arc<Policy>,
) -> Result<()> {
    registry.register(CustomToolListTool {
        store: store.clone(),
    })?;
    registry.register(CustomToolGetTool {
        store: store.clone(),
    })?;
    registry.register(CustomToolSaveTool {
        store: store.clone(),
        policy: Arc::clone(&policy),
    })?;
    registry.register(CustomToolDeleteTool { store, policy })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use crate::domain::new_id;
    use std::net::{IpAddr, Ipv4Addr};

    fn test_store() -> Store {
        Store::open(
            std::env::temp_dir().join(format!("serabot-custom-tools-test-{}.db", new_id())),
            384,
            5000,
        )
        .unwrap()
    }

    #[test]
    fn slug_validation_enforces_rules() {
        assert!(validate_custom_slug("fx_quote").is_ok());
        assert!(validate_custom_slug("a1-b2").is_ok());
        assert!(validate_custom_slug("a").is_err());
        assert!(validate_custom_slug("1abc").is_err());
        assert!(validate_custom_slug("BadSlug").is_err());
        assert!(validate_custom_slug("bad.slug").is_err());
        assert!(validate_custom_slug(&"a".repeat(41)).is_err());
    }

    #[test]
    fn http_templates_encode_urls_escape_json_and_block_vault_abuse() {
        let rendered = render_url_template(
            "https://api.example.com/items/{{id}}?q={{q}}",
            &json!({ "id": "a/b", "q": "hello world&x=1" }),
        )
        .unwrap();
        assert_eq!(
            rendered.as_str(),
            "https://api.example.com/items/a%2Fb?q=hello%20world%26x%3D1"
        );

        let body = render_body_template(
            r#"{"msg":"{{text}}","hello":"Hello {{text}}!","count":{{n}}}"#,
            &json!({ "text": "line1\n\"quoted\"", "n": 42 }),
        )
        .unwrap();
        let parsed: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(parsed["msg"], "line1\n\"quoted\"");
        assert_eq!(parsed["hello"], "Hello line1\n\"quoted\"!");
        assert_eq!(parsed["count"], 42);

        // Vault placeholders must be rejected in URL and body.
        assert!(
            render_url_template("https://api.example.com/?k={{vault:api}}", &json!({})).is_err()
        );
        assert!(render_body_template(r#"{"k":"{{vault:api}}"}"#, &json!({})).is_err());
        assert!(
            validate_http_config(
                &CustomHttpConfig {
                    method: "GET".into(),
                    url_template: "https://api.example.com/?k={{vault:api}}".into(),
                    headers: BTreeMap::new(),
                    body_template: None,
                    timeout_secs: None,
                    max_response_bytes: None,
                },
                &Policy::empty()
            )
            .is_err()
        );
    }

    #[tokio::test]
    async fn custom_http_blocks_private_dns_and_honors_approval_flags() {
        let dir = tempfile::tempdir().unwrap();
        let store = test_store();
        let admin_id = store.admin_user_id().unwrap();
        let users = Arc::new(UserSecrets::with_master_key(store.clone(), [7u8; 32]).unwrap());
        let cfg = Config {
            base_dir: dir.path().to_path_buf(),
            ..Default::default()
        };
        let ws = Arc::new(ManagedPythonWorkspace::new(&cfg));
        let artifacts = Arc::new(ArtifactStore::new(dir.path().join("artifacts")).unwrap());
        let policy = Arc::new(Policy::empty());
        let mirror = LibraryMirror::new(cfg.clone(), None);
        let tools = CustomTools::new(
            store.clone(),
            users,
            ws,
            artifacts,
            policy,
            mirror,
            dir.path().join("inbox"),
        );

        let row = store
            .upsert_custom_tool(
                &admin_id,
                &CustomToolUpsert {
                    slug: "webhook_test".into(),
                    name: "Webhook".into(),
                    description: "Calls example".into(),
                    kind: "http".into(),
                    config: serde_json::to_value(CustomHttpConfig {
                        method: "POST".into(),
                        url_template: "https://api.example.com/hook".into(),
                        headers: BTreeMap::new(),
                        body_template: Some(r#"{"x":"{{x}}"}"#.into()),
                        timeout_secs: Some(5),
                        max_response_bytes: None,
                    })
                    .unwrap(),
                    parameters_schema: json!({"type": "object"}),
                    read_only: false,
                    enabled: true,
                },
            )
            .unwrap();

        let tool = CustomTool {
            tools: tools.clone(),
            row,
        };
        assert!(tool.requires_approval(&json!({})));
        assert!(!tool.allow_standing_grant(&json!({})));
        assert!(tool.spec().external_effect);

        let ctx = ToolContext {
            user_id: admin_id.clone(),
            actor: admin_id,
            bot: "main".into(),
            task_id: None,
            turn_id: None,
            conversation_id: None,
            allowed_tools: Default::default(),
            require_approval: Default::default(),
        };
        let err = tool
            .run_http_with_lookup(json!({"x": "ok"}), &ctx, |_host, port| async move {
                Ok(vec![SocketAddr::new(
                    IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1)),
                    port,
                )])
            })
            .await
            .unwrap_err();
        assert!(matches!(err, SeraError::Forbidden(_)), "{err:?}");
    }

    #[tokio::test]
    async fn management_tools_save_list_get_and_delete() {
        let store = test_store();
        let admin_id = store.admin_user_id().unwrap();
        let mut reg = ToolRegistry::default();
        register_custom_tool_management(&mut reg, store.clone(), Arc::new(Policy::empty()))
            .unwrap();

        let save = reg.get(CUSTOM_TOOL_SAVE).unwrap();
        assert!(save.requires_approval(&json!({})));
        assert!(!save.allow_standing_grant(&json!({})));

        let ctx = ToolContext {
            user_id: admin_id.clone(),
            actor: admin_id,
            bot: "main".into(),
            task_id: None,
            turn_id: None,
            conversation_id: None,
            allowed_tools: Default::default(),
            require_approval: Default::default(),
        };
        save.execute(
            json!({
                "slug": "sum_two",
                "name": "Sum Two",
                "description": "Adds two numbers",
                "kind": "python",
                "config": { "script": "print(1+2)" },
                "read_only": true,
            }),
            &ctx,
        )
        .await
        .unwrap();

        let list = reg.get(CUSTOM_TOOL_LIST).unwrap();
        let listed = list.execute(json!({}), &ctx).await.unwrap();
        assert_eq!(listed.data.unwrap()["tools"][0]["slug"], "sum_two");

        let get = reg.get(CUSTOM_TOOL_GET).unwrap();
        let got = get.execute(json!({"slug": "sum_two"}), &ctx).await.unwrap();
        assert_eq!(got.data.unwrap()["name"], "Sum Two");

        let del = reg.get(CUSTOM_TOOL_DELETE).unwrap();
        assert!(del.requires_approval(&json!({})));
        del.execute(json!({"slug": "sum_two"}), &ctx).await.unwrap();
        assert!(store.list_custom_tools(&ctx.user_id).unwrap().is_empty());
    }
}
