//! Accessibility-tree outline with stable element refs (`e1..eN`), and the
//! small key table for `browser_press`.
//!
//! Pure functions over CDP JSON so they are unit-testable without Chromium.

use std::collections::HashMap;

use serde_json::Value;

use crate::error::{Result, SeraError};
use crate::util::truncate_chars;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefTarget {
    pub backend_node_id: i64,
    pub role: String,
    pub name: String,
}

#[derive(Debug, Clone, Default)]
pub struct Outline {
    pub text: String,
    /// `refs[0]` is `e1`.
    pub refs: Vec<RefTarget>,
    /// Only the actionable elements (one line each, same `[eN]` refs): the
    /// compact `interactive` snapshot mode.
    pub interactive: String,
}

/// How much of the page `browser_snapshot` returns.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SnapshotMode {
    /// Only actionable elements, compact.
    Interactive,
    /// The whole outline (default).
    Full,
    /// Readable main text, bounded; no refs.
    Text,
}

impl SnapshotMode {
    pub fn parse(raw: Option<&str>) -> Result<Self> {
        match raw
            .map(|value| value.trim().to_ascii_lowercase())
            .as_deref()
        {
            None | Some("") | Some("full") => Ok(Self::Full),
            Some("interactive") => Ok(Self::Interactive),
            Some("text") => Ok(Self::Text),
            Some(other) => Err(SeraError::Validation(format!(
                "mode must be interactive, full or text (got '{other}')"
            ))),
        }
    }
}

/// One element found by [`find_in_outline`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FindHit {
    /// The ref (`e3`), or `None` for plain text that is not an element.
    pub reference: Option<String>,
    pub line: String,
}

/// Find elements on a fresh outline by ARIA role and/or accessible name, or
/// lines by visible text. Matching is case-insensitive; `name` and `text` match
/// anywhere. Exact name matches come first. Pure so it is testable without a
/// browser.
pub fn find_in_outline(
    outline: &Outline,
    role: Option<&str>,
    name: Option<&str>,
    text: Option<&str>,
    limit: usize,
) -> Vec<FindHit> {
    let role = role
        .map(|value| value.trim().to_lowercase())
        .filter(|v| !v.is_empty());
    let name = name
        .map(|value| value.trim().to_lowercase())
        .filter(|v| !v.is_empty());
    let text = text
        .map(|value| value.trim().to_lowercase())
        .filter(|v| !v.is_empty());
    let mut exact: Vec<FindHit> = Vec::new();
    let mut partial: Vec<FindHit> = Vec::new();
    if role.is_some() || name.is_some() {
        for (index, target) in outline.refs.iter().enumerate() {
            if let Some(role) = &role
                && target.role.to_lowercase() != *role
            {
                continue;
            }
            let target_name = target.name.to_lowercase();
            let is_exact = match &name {
                Some(wanted) => {
                    if !target_name.contains(wanted.as_str()) {
                        continue;
                    }
                    target_name == *wanted
                }
                None => true,
            };
            let hit = FindHit {
                reference: Some(format!("e{}", index + 1)),
                line: if target.name.is_empty() {
                    target.role.clone()
                } else {
                    format!("{} \"{}\"", target.role, target.name)
                },
            };
            if is_exact {
                exact.push(hit);
            } else {
                partial.push(hit);
            }
        }
    }
    if let Some(text) = &text {
        for line in outline.text.lines() {
            if !line.to_lowercase().contains(text.as_str()) {
                continue;
            }
            let reference = line
                .strip_prefix("[e")
                .and_then(|rest| rest.split_once("] "))
                .filter(|(digits, _)| digits.bytes().all(|b| b.is_ascii_digit()))
                .map(|(digits, _)| format!("e{digits}"));
            let hit = FindHit {
                reference,
                line: line
                    .split_once("] ")
                    .filter(|_| line.starts_with("[e"))
                    .map_or(line, |(_, rest)| rest)
                    .to_owned(),
            };
            if hit.reference.is_some() {
                exact.push(hit);
            } else {
                partial.push(hit);
            }
        }
    }
    exact.extend(partial);
    let mut seen = std::collections::HashSet::new();
    exact.retain(|hit| match &hit.reference {
        Some(reference) => seen.insert(reference.clone()),
        None => true,
    });
    exact.truncate(limit);
    exact
}

impl Outline {
    pub fn target(&self, reference: &str) -> Result<&RefTarget> {
        let index = parse_ref(reference)?;
        self.refs.get(index - 1).ok_or_else(|| {
            SeraError::Validation(format!(
                "unknown element ref '{reference}'; take a new browser_snapshot"
            ))
        })
    }
}

/// `"e12"` -> 12. Refs are 1-based; anything else is rejected.
pub fn parse_ref(reference: &str) -> Result<usize> {
    reference
        .strip_prefix('e')
        .and_then(|digits| {
            if digits.len() <= 5 && digits.bytes().all(|b| b.is_ascii_digit()) {
                digits.parse::<usize>().ok()
            } else {
                None
            }
        })
        .filter(|index| *index >= 1)
        .ok_or_else(|| SeraError::Validation("ref must look like e1, e2, ...".into()))
}

const INTERACTIVE: &[&str] = &[
    "link",
    "button",
    "textbox",
    "searchbox",
    "combobox",
    "checkbox",
    "radio",
    "switch",
    "menuitem",
    "menuitemcheckbox",
    "menuitemradio",
    "tab",
    "option",
    "slider",
    "spinbutton",
    "listbox",
    "treeitem",
];

const LANDMARKS: &[&str] = &[
    "main",
    "navigation",
    "banner",
    "contentinfo",
    "form",
    "search",
    "dialog",
    "alertdialog",
    "complementary",
    "region",
];

const MAX_DEPTH: usize = 60;
const MAX_NAME_CHARS: usize = 160;

fn prop_str(node: &Value, key: &str) -> String {
    node.get(key)
        .and_then(|v| v.get("value"))
        .map(|v| match v {
            Value::String(s) => s.clone(),
            Value::Null => String::new(),
            other => other.to_string(),
        })
        .unwrap_or_default()
}

fn state_flags(node: &Value) -> Vec<String> {
    let mut flags = Vec::new();
    if let Some(props) = node.get("properties").and_then(Value::as_array) {
        for prop in props {
            let name = prop.get("name").and_then(Value::as_str).unwrap_or("");
            let value = prop.get("value").and_then(|v| v.get("value"));
            match (name, value) {
                ("checked", Some(Value::String(s))) if s == "true" => flags.push("checked".into()),
                ("checked", Some(Value::Bool(true))) => flags.push("checked".into()),
                ("checked", Some(Value::String(s))) if s == "mixed" => flags.push("mixed".into()),
                ("disabled", Some(Value::Bool(true))) => flags.push("disabled".into()),
                ("expanded", Some(Value::Bool(true))) => flags.push("expanded".into()),
                ("required", Some(Value::Bool(true))) => flags.push("required".into()),
                ("selected", Some(Value::Bool(true))) => flags.push("selected".into()),
                ("level", Some(Value::Number(n))) => flags.push(format!("level {n}")),
                _ => {}
            }
        }
    }
    flags
}

/// Build the outline from `Accessibility.getFullAXTree` nodes.
pub fn build_outline(nodes: &[Value], max_chars: usize, max_refs: usize) -> Outline {
    let by_id: HashMap<&str, &Value> = nodes
        .iter()
        .filter_map(|node| {
            node.get("nodeId")
                .and_then(Value::as_str)
                .map(|id| (id, node))
        })
        .collect();
    let root = nodes
        .iter()
        .find(|node| node.get("parentId").is_none())
        .or_else(|| nodes.first());
    let mut out = Outline::default();
    let mut lines: Vec<String> = Vec::new();
    let mut interactive_lines: Vec<String> = Vec::new();
    let mut used = 0usize;
    if let Some(root) = root {
        let mut stack: Vec<(&Value, usize)> = vec![(root, 0)];
        while let Some((node, depth)) = stack.pop() {
            if used >= max_chars {
                lines.push("... (outline truncated)".into());
                break;
            }
            let role = prop_str(node, "role");
            let ignored = node
                .get("ignored")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let name = truncate_chars(prop_str(node, "name").trim(), MAX_NAME_CHARS);
            let mut descend = depth < MAX_DEPTH;
            if !ignored {
                let is_interactive = INTERACTIVE.contains(&role.as_str());
                if is_interactive {
                    let backend = node.get("backendDOMNodeId").and_then(Value::as_i64);
                    let mut line = String::new();
                    if let Some(backend) = backend.filter(|_| out.refs.len() < max_refs) {
                        out.refs.push(RefTarget {
                            backend_node_id: backend,
                            role: role.clone(),
                            name: name.clone(),
                        });
                        line.push_str(&format!("[e{}] ", out.refs.len()));
                    }
                    line.push_str(&role);
                    if !name.is_empty() {
                        line.push_str(&format!(" \"{name}\""));
                    }
                    let value = truncate_chars(prop_str(node, "value").trim(), 80);
                    if !value.is_empty() {
                        line.push_str(&format!(" value=\"{value}\""));
                    }
                    let flags = state_flags(node);
                    if !flags.is_empty() {
                        line.push_str(&format!(" ({})", flags.join(", ")));
                    }
                    used += line.len();
                    if line.starts_with("[e") {
                        interactive_lines.push(line.clone());
                    }
                    lines.push(line);
                    // The text children of a control repeat its name.
                    descend = false;
                } else if role == "heading" {
                    if !name.is_empty() {
                        let line = format!("# {name}");
                        used += line.len();
                        lines.push(line);
                    }
                    descend = false;
                } else if role == "StaticText" || role == "text" {
                    if !name.is_empty() {
                        used += name.len();
                        lines.push(name);
                    }
                } else if LANDMARKS.contains(&role.as_str()) {
                    let line = if name.is_empty() {
                        format!("-- {role}")
                    } else {
                        format!("-- {role} \"{name}\"")
                    };
                    used += line.len();
                    lines.push(line);
                } else if (role == "image" || role == "img") && !name.is_empty() {
                    let line = format!("image \"{name}\"");
                    used += line.len();
                    lines.push(line);
                }
            }
            if descend && let Some(children) = node.get("childIds").and_then(Value::as_array) {
                for child in children.iter().rev() {
                    if let Some(child) = child.as_str().and_then(|id| by_id.get(id)) {
                        stack.push((child, depth + 1));
                    }
                }
            }
        }
    }
    if lines.is_empty() {
        lines.push("(empty page)".into());
    }
    out.text = lines.join("\n");
    out.interactive = if interactive_lines.is_empty() {
        "(no interactive elements)".to_owned()
    } else {
        interactive_lines.join("\n")
    };
    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyDef {
    pub key: String,
    pub code: String,
    pub windows_virtual_key_code: i64,
    pub text: Option<String>,
}

/// US-layout punctuation: `(character, shifted, code, virtual key)`.
const PUNCTUATION: &[(char, char, &str, i64)] = &[
    (';', ':', "Semicolon", 186),
    ('=', '+', "Equal", 187),
    (',', '<', "Comma", 188),
    ('-', '_', "Minus", 189),
    ('.', '>', "Period", 190),
    ('/', '?', "Slash", 191),
    ('`', '~', "Backquote", 192),
    ('[', '{', "BracketLeft", 219),
    ('\\', '|', "Backslash", 220),
    (']', '}', "BracketRight", 221),
    ('\'', '"', "Quote", 222),
];

/// Shift + digit, in digit order.
const SHIFTED_DIGITS: &str = ")!@#$%^&*(";

/// The same key with Shift held: letters, digits and punctuation type their
/// upper character.
pub fn shifted_key(mut def: KeyDef) -> KeyDef {
    let mut chars = def.key.chars();
    let (Some(c), None) = (chars.next(), chars.next()) else {
        return def;
    };
    let upper = if c.is_ascii_alphabetic() {
        Some(c.to_ascii_uppercase())
    } else if let Some(digit) = c.to_digit(10) {
        SHIFTED_DIGITS.chars().nth(digit as usize)
    } else {
        PUNCTUATION
            .iter()
            .find(|entry| entry.0 == c)
            .map(|entry| entry.1)
    };
    if let Some(upper) = upper {
        def.key = upper.to_string();
        def.text = Some(upper.to_string());
    }
    def
}

/// Keys the bot or the user may press. Modifiers are passed apart from the name.
pub fn key_def(name: &str) -> Option<KeyDef> {
    let make = |key: &str, code: &str, vk: i64, text: Option<&str>| KeyDef {
        key: key.into(),
        code: code.into(),
        windows_virtual_key_code: vk,
        text: text.map(str::to_owned),
    };
    let lower = if name == " " {
        name.to_owned()
    } else {
        name.trim().to_ascii_lowercase()
    };
    if let Some(number) = lower
        .strip_prefix('f')
        .filter(|n| !n.starts_with(['0', '+']))
        .and_then(|n| n.parse::<i64>().ok())
        .filter(|n| (1..=12).contains(n))
    {
        let key = format!("F{number}");
        return Some(make(&key, &key, 111 + number, None));
    }
    let def = match lower.as_str() {
        "insert" => make("Insert", "Insert", 45, None),
        "enter" | "return" => make("Enter", "Enter", 13, Some("\r")),
        "tab" => make("Tab", "Tab", 9, None),
        "escape" | "esc" => make("Escape", "Escape", 27, None),
        "backspace" => make("Backspace", "Backspace", 8, None),
        "delete" => make("Delete", "Delete", 46, None),
        "space" | " " => make(" ", "Space", 32, Some(" ")),
        "arrowup" | "up" => make("ArrowUp", "ArrowUp", 38, None),
        "arrowdown" | "down" => make("ArrowDown", "ArrowDown", 40, None),
        "arrowleft" | "left" => make("ArrowLeft", "ArrowLeft", 37, None),
        "arrowright" | "right" => make("ArrowRight", "ArrowRight", 39, None),
        "home" => make("Home", "Home", 36, None),
        "end" => make("End", "End", 35, None),
        "pageup" => make("PageUp", "PageUp", 33, None),
        "pagedown" => make("PageDown", "PageDown", 34, None),
        _ => {
            let mut chars = lower.chars();
            match (chars.next(), chars.next()) {
                (Some(c), None) if c.is_ascii_alphabetic() => {
                    let upper = c.to_ascii_uppercase();
                    make(
                        &c.to_string(),
                        &format!("Key{upper}"),
                        upper as i64,
                        Some(&c.to_string()),
                    )
                }
                (Some(c), None) if c.is_ascii_digit() => make(
                    &c.to_string(),
                    &format!("Digit{c}"),
                    c as i64,
                    Some(&c.to_string()),
                ),
                (Some(c), None) => {
                    let text = c.to_string();
                    if let Some(&(_, _, code, vk)) = PUNCTUATION.iter().find(|p| p.0 == c) {
                        make(&text, code, vk, Some(&text))
                    } else if let Some(&(_, _, code, vk)) = PUNCTUATION.iter().find(|p| p.1 == c) {
                        make(&text, code, vk, Some(&text))
                    } else {
                        let digit = SHIFTED_DIGITS.chars().position(|s| s == c)?;
                        make(
                            &text,
                            &format!("Digit{digit}"),
                            48 + digit as i64,
                            Some(&text),
                        )
                    }
                }
                _ => return None,
            }
        }
    };
    Some(def)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn node(
        id: &str,
        parent: Option<&str>,
        role: &str,
        name: &str,
        kids: &[&str],
        backend: Option<i64>,
    ) -> Value {
        let mut n = json!({
            "nodeId": id,
            "ignored": false,
            "role": {"type": "role", "value": role},
            "name": {"type": "computedString", "value": name},
            "childIds": kids,
        });
        if let Some(p) = parent {
            n["parentId"] = json!(p);
        }
        if let Some(b) = backend {
            n["backendDOMNodeId"] = json!(b);
        }
        n
    }

    fn sample() -> Vec<Value> {
        let mut input = node("5", Some("2"), "textbox", "Email", &[], Some(105));
        input["value"] = json!({"type": "string", "value": "a@b.c"});
        input["properties"] =
            json!([{"name": "required", "value": {"type": "boolean", "value": true}}]);
        vec![
            node("1", None, "RootWebArea", "Login", &["2", "3", "9"], Some(1)),
            node("2", Some("1"), "form", "", &["5", "6", "7"], Some(102)),
            node("3", Some("1"), "heading", "Welcome back", &["4"], Some(103)),
            node("4", Some("3"), "StaticText", "Welcome back", &[], Some(104)),
            input,
            node("6", Some("2"), "button", "Sign in", &["8"], Some(106)),
            node("7", Some("2"), "link", "Forgot password?", &[], Some(107)),
            node("8", Some("6"), "StaticText", "Sign in", &[], Some(108)),
            node("9", Some("1"), "StaticText", "Plain text", &[], Some(109)),
        ]
    }

    #[test]
    fn builds_outline_with_refs_in_document_order() {
        let outline = build_outline(&sample(), 10_000, 100);
        assert_eq!(
            outline.text,
            "-- form\n[e1] textbox \"Email\" value=\"a@b.c\" (required)\n[e2] button \"Sign in\"\n[e3] link \"Forgot password?\"\n# Welcome back\nPlain text"
        );
        assert_eq!(outline.refs.len(), 3);
        assert_eq!(outline.target("e2").unwrap().backend_node_id, 106);
        assert_eq!(outline.target("e3").unwrap().role, "link");
    }

    #[test]
    fn ref_lookup_rejects_bad_and_unknown_refs() {
        let outline = build_outline(&sample(), 10_000, 100);
        for bad in ["", "e", "e0", "1", "E1", "e1x", "e-1", "e999999", "e1 "] {
            assert!(outline.target(bad).is_err(), "{bad}");
        }
        assert!(outline.target("e4").is_err());
    }

    #[test]
    fn ignored_nodes_are_skipped_but_children_visited() {
        let mut nodes = sample();
        nodes[1]["ignored"] = json!(true);
        let outline = build_outline(&nodes, 10_000, 100);
        assert!(!outline.text.contains("-- form"));
        assert!(outline.text.contains("[e1] textbox"));
    }

    #[test]
    fn caps_refs_and_characters() {
        let outline = build_outline(&sample(), 10_000, 1);
        assert_eq!(outline.refs.len(), 1);
        assert!(outline.text.contains("[e1] textbox"));
        assert!(outline.text.contains("button \"Sign in\""));
        assert!(!outline.text.contains("[e2]"));
        let tiny = build_outline(&sample(), 5, 100);
        assert!(tiny.text.contains("outline truncated"));
    }

    #[test]
    fn empty_tree_is_reported() {
        assert_eq!(build_outline(&[], 100, 10).text, "(empty page)");
    }

    #[test]
    fn key_table() {
        assert_eq!(key_def("Enter").unwrap().windows_virtual_key_code, 13);
        assert_eq!(key_def("ESC").unwrap().key, "Escape");
        assert_eq!(key_def("a").unwrap().code, "KeyA");
        assert_eq!(key_def("7").unwrap().code, "Digit7");
        assert!(key_def("Control+C").is_none());
        assert!(key_def("F13").is_none());
        assert!(key_def("").is_none());
    }

    #[test]
    fn function_keys_punctuation_and_shift() {
        assert_eq!(key_def("F1").unwrap().windows_virtual_key_code, 112);
        assert_eq!(key_def("f12").unwrap().windows_virtual_key_code, 123);
        assert_eq!(key_def("f").unwrap().code, "KeyF");
        assert_eq!(key_def("Insert").unwrap().windows_virtual_key_code, 45);
        assert_eq!(key_def(" ").unwrap().code, "Space");
        for c in ('!'..='~').filter(char::is_ascii_punctuation) {
            assert!(key_def(&c.to_string()).is_some(), "{c}");
        }
        assert_eq!(key_def("?").unwrap().code, "Slash");
        assert_eq!(key_def("@").unwrap().code, "Digit2");
        assert_eq!(shifted_key(key_def("a").unwrap()).key, "A");
        assert_eq!(shifted_key(key_def("1").unwrap()).key, "!");
        assert_eq!(shifted_key(key_def("/").unwrap()).key, "?");
        assert_eq!(shifted_key(key_def("Enter").unwrap()).key, "Enter");
    }
}

#[cfg(test)]
mod mode_tests;
