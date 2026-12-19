//! The `extract_structured` tool (0.75.4, Pillar 2): deterministic,
//! schema-validated JSON extraction.
//!
//! The model reads a document (via `rag_search` / document tools), proposes a
//! structured JSON value, and calls this tool with the JSON Schema and its
//! proposal. The tool validates the proposal against the schema *deterministically*
//! — no LLM call, no network — and returns the validated value or the exact
//! validation errors. This keeps structured extraction honest: a value that does
//! not conform to the schema never reaches downstream tools as if it did.
//!
//! When `document_id` is supplied (and owned by the acting user) the result
//! also carries the citation handle `[cite:<doc_id>:<chunk_idx>]` for every
//! chunk of that document, so the extraction stays traceable to its source.

use async_trait::async_trait;
use serde_json::{Value, json};

use crate::error::{Result, SeraError};
use crate::gateway::{Tool, ToolContext, ToolOutput, ToolSpec};
use crate::store::Store;

/// Maximum schema size accepted (serialized bytes).
const MAX_SCHEMA_BYTES: usize = 64 * 1024;
/// Maximum candidate data size accepted (serialized bytes).
const MAX_DATA_BYTES: usize = 256 * 1024;
/// Maximum validation errors reported per call.
const MAX_ERRORS: usize = 50;

pub struct ExtractStructuredTool {
    store: Store,
}

impl ExtractStructuredTool {
    pub fn new(store: Store) -> Self {
        Self { store }
    }
}

#[async_trait]
impl Tool for ExtractStructuredTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "extract_structured".into(),
            description: "Validate a JSON value against a JSON Schema deterministically. \
                Pass the schema and the extracted candidate data; returns the validated \
                value or the exact schema violations. No model call is made."
                .into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "schema": {
                        "type": "object",
                        "description": "JSON Schema (subset: type, properties, required, items, enum, minimum, maximum, minLength, maxLength, pattern, additionalProperties, minItems, maxItems)"
                    },
                    "data": {
                        "description": "The candidate JSON value to validate against the schema"
                    },
                    "document_id": {
                        "type": "string",
                        "description": "Optional indexed document id the data was extracted from; adds citation handles to the result"
                    }
                },
                "required": ["schema", "data"],
                "additionalProperties": false
            }),
            external_effect: false,
        }
    }

    async fn execute(&self, args: Value, context: &ToolContext) -> Result<ToolOutput> {
        let schema = args
            .get("schema")
            .cloned()
            .ok_or_else(|| SeraError::Validation("schema is required".into()))?;
        let data = args
            .get("data")
            .cloned()
            .ok_or_else(|| SeraError::Validation("data is required".into()))?;

        if serde_json::to_string(&schema)?.len() > MAX_SCHEMA_BYTES {
            return Err(SeraError::Validation("schema is too large".into()));
        }
        if serde_json::to_string(&data)?.len() > MAX_DATA_BYTES {
            return Err(SeraError::Validation("data is too large".into()));
        }
        if !schema.is_object() {
            return Err(SeraError::Validation("schema must be a JSON object".into()));
        }

        let mut errors = Vec::new();
        validate_value(&schema, &data, "$", &mut errors);
        errors.truncate(MAX_ERRORS);
        let valid = errors.is_empty();

        let mut result = json!({
            "valid": valid,
            "errors": errors,
        });
        if valid {
            result["validated"] = data;
        }

        // Attach citation handles when a source document is named. Ownership
        // is enforced by the UID-scoped store method: another user's document
        // yields NotFound rather than citation handles.
        if let Some(document_id) = args.get("document_id").and_then(Value::as_str) {
            crate::util::validate_id(document_id)?;
            let chunk_count = self
                .store
                .count_document_chunks(&context.user_id, document_id)?;
            let handles: Vec<String> = (0..chunk_count)
                .map(|idx| crate::doc_collections::citation_handle(document_id, idx))
                .collect();
            result["document_id"] = json!(document_id);
            result["citations"] = json!(handles);
        }

        Ok(ToolOutput {
            content: if valid {
                "Extraction is valid against the schema.".into()
            } else {
                format!(
                    "Extraction failed schema validation with {} error(s).",
                    errors.len()
                )
            },
            data: Some(result),
            ..ToolOutput::default()
        })
    }
}

/// Validate `value` against `schema`, pushing human-readable errors.
/// Supports the JSON Schema subset listed in the tool description.
fn validate_value(schema: &Value, value: &Value, path: &str, errors: &mut Vec<String>) {
    if errors.len() >= MAX_ERRORS {
        return;
    }
    let Some(schema_obj) = schema.as_object() else {
        return;
    };

    // `type` can be a string or an array of strings.
    if let Some(type_value) = schema_obj.get("type") {
        let types: Vec<&str> = match type_value {
            Value::String(s) => vec![s.as_str()],
            Value::Array(arr) => arr.iter().filter_map(Value::as_str).collect(),
            _ => vec![],
        };
        if !types.is_empty() && !types.iter().any(|t| type_matches(t, value)) {
            errors.push(format!(
                "{path}: expected type {} but got {}",
                types.join(" | "),
                json_type_name(value)
            ));
            return;
        }
    }

    if let Some(enum_values) = schema_obj.get("enum").and_then(Value::as_array)
        && !enum_values.contains(value)
    {
        errors.push(format!("{path}: value is not in the allowed enum"));
    }

    match value {
        Value::Object(map) => {
            if let Some(required) = schema_obj.get("required").and_then(Value::as_array) {
                for key in required.iter().filter_map(Value::as_str) {
                    if !map.contains_key(key) {
                        errors.push(format!("{path}: missing required property '{key}'"));
                    }
                }
            }
            if let Some(properties) = schema_obj.get("properties").and_then(Value::as_object) {
                for (key, prop_schema) in properties {
                    if let Some(prop_value) = map.get(key) {
                        validate_value(prop_schema, prop_value, &format!("{path}.{key}"), errors);
                    }
                }
            }
            if let Some(additional) = schema_obj.get("additionalProperties") {
                let properties = schema_obj.get("properties").and_then(Value::as_object);
                for key in map.keys() {
                    let known = properties.map(|p| p.contains_key(key)).unwrap_or(false);
                    if known {
                        continue;
                    }
                    match additional {
                        Value::Bool(false) => {
                            errors.push(format!("{path}: unexpected property '{key}'"));
                        }
                        Value::Object(_) => {
                            if let Some(prop_value) = map.get(key) {
                                validate_value(
                                    additional,
                                    prop_value,
                                    &format!("{path}.{key}"),
                                    errors,
                                );
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
        Value::Array(items) => {
            if let Some(min_items) = schema_obj.get("minItems").and_then(Value::as_u64)
                && (items.len() as u64) < min_items
            {
                errors.push(format!(
                    "{path}: expected at least {min_items} items but got {}",
                    items.len()
                ));
            }
            if let Some(max_items) = schema_obj.get("maxItems").and_then(Value::as_u64)
                && (items.len() as u64) > max_items
            {
                errors.push(format!(
                    "{path}: expected at most {max_items} items but got {}",
                    items.len()
                ));
            }
            if let Some(item_schema) = schema_obj.get("items") {
                for (index, item) in items.iter().enumerate() {
                    validate_value(item_schema, item, &format!("{path}[{index}]"), errors);
                }
            }
        }
        Value::String(s) => {
            let len = s.chars().count() as u64;
            if let Some(min_len) = schema_obj.get("minLength").and_then(Value::as_u64)
                && len < min_len
            {
                errors.push(format!("{path}: string shorter than minLength {min_len}"));
            }
            if let Some(max_len) = schema_obj.get("maxLength").and_then(Value::as_u64)
                && len > max_len
            {
                errors.push(format!("{path}: string longer than maxLength {max_len}"));
            }
            if let Some(pattern) = schema_obj.get("pattern").and_then(Value::as_str)
                && let Ok(re) = regex::Regex::new(pattern)
                && !re.is_match(s)
            {
                errors.push(format!("{path}: string does not match pattern '{pattern}'"));
            }
        }
        Value::Number(n) => {
            if let Some(minimum) = schema_obj.get("minimum").and_then(Value::as_f64)
                && n.as_f64().map(|v| v < minimum).unwrap_or(false)
            {
                errors.push(format!("{path}: number below minimum {minimum}"));
            }
            if let Some(maximum) = schema_obj.get("maximum").and_then(Value::as_f64)
                && n.as_f64().map(|v| v > maximum).unwrap_or(false)
            {
                errors.push(format!("{path}: number above maximum {maximum}"));
            }
        }
        _ => {}
    }
}

fn type_matches(expected: &str, value: &Value) -> bool {
    match expected {
        "object" => value.is_object(),
        "array" => value.is_array(),
        "string" => value.is_string(),
        "number" => value.is_number(),
        "integer" => value.as_i64().is_some() || value.as_u64().is_some(),
        "boolean" => value.is_boolean(),
        "null" => value.is_null(),
        _ => true,
    }
}

fn json_type_name(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn validate(schema: Value, data: Value) -> Vec<String> {
        let mut errors = Vec::new();
        validate_value(&schema, &data, "$", &mut errors);
        errors
    }

    #[test]
    fn accepts_conforming_object() {
        let schema = json!({
            "type": "object",
            "properties": {
                "name": {"type": "string", "minLength": 1},
                "amount": {"type": "number", "minimum": 0},
                "tags": {"type": "array", "items": {"type": "string"}}
            },
            "required": ["name", "amount"],
            "additionalProperties": false
        });
        let data = json!({"name": "Invoice", "amount": 42.5, "tags": ["a", "b"]});
        assert!(validate(schema, data).is_empty());
    }

    #[test]
    fn rejects_missing_required_and_wrong_types() {
        let schema = json!({
            "type": "object",
            "properties": {
                "name": {"type": "string"},
                "amount": {"type": "number", "minimum": 0}
            },
            "required": ["name", "amount"]
        });
        let errors = validate(schema.clone(), json!({"amount": -5}));
        assert!(
            errors
                .iter()
                .any(|e| e.contains("missing required property 'name'"))
        );
        assert!(errors.iter().any(|e| e.contains("below minimum")));

        let errors = validate(schema, json!({"name": 42, "amount": "x"}));
        assert!(errors.iter().any(|e| e.contains("expected type string")));
        assert!(errors.iter().any(|e| e.contains("expected type number")));
    }

    #[test]
    fn rejects_additional_properties_when_false() {
        let schema = json!({
            "type": "object",
            "properties": {"a": {"type": "string"}},
            "additionalProperties": false
        });
        let errors = validate(schema, json!({"a": "ok", "b": 1}));
        assert!(errors.iter().any(|e| e.contains("unexpected property 'b'")));
    }

    #[test]
    fn validates_array_items_and_enum() {
        let schema = json!({
            "type": "array",
            "items": {"type": "object", "properties": {"role": {"enum": ["a", "b"]}}, "required": ["role"]}
        });
        assert!(validate(schema.clone(), json!([{"role": "a"}, {"role": "b"}])).is_empty());
        let errors = validate(schema, json!([{"role": "c"}, {}]));
        assert!(errors.iter().any(|e| e.contains("enum")));
        assert!(
            errors
                .iter()
                .any(|e| e.contains("missing required property 'role'"))
        );
    }

    #[test]
    fn validates_string_constraints() {
        let schema =
            json!({"type": "string", "minLength": 3, "maxLength": 5, "pattern": "^[a-z]+$"});
        assert!(validate(schema.clone(), json!("abc")).is_empty());
        assert!(!validate(schema.clone(), json!("ab")).is_empty());
        assert!(!validate(schema.clone(), json!("abcdef")).is_empty());
        assert!(!validate(schema, json!("ABC")).is_empty());
    }

    #[test]
    fn validates_nested_and_union_types() {
        let schema = json!({
            "type": "object",
            "properties": {
                "id": {"type": ["string", "integer"]},
                "address": {
                    "type": "object",
                    "properties": {"city": {"type": "string"}},
                    "required": ["city"]
                }
            }
        });
        assert!(
            validate(
                schema.clone(),
                json!({"id": "abc", "address": {"city": "Rabat"}})
            )
            .is_empty()
        );
        assert!(
            validate(
                schema.clone(),
                json!({"id": 42, "address": {"city": "Rabat"}})
            )
            .is_empty()
        );
        let errors = validate(schema, json!({"id": 1.5, "address": {}}));
        assert!(
            errors
                .iter()
                .any(|e| e.contains("expected type string | integer"))
        );
        assert!(
            errors
                .iter()
                .any(|e| e.contains("missing required property 'city'"))
        );
    }
}
