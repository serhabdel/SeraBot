//! Owner input of the live view (0.74.38): pointer, wheel, key chords and the
//! page selection.
//!
//! CDP used here: `Input.dispatchMouseEvent`, `Input.dispatchKeyEvent`,
//! `Runtime.evaluate` and `Runtime.callFunctionOn`.

use serde_json::{Value, json};

use super::{ChromiumBackend, browser_error};
use crate::browser::manager::{Modifiers, MouseAction, MouseButton};
use crate::browser::outline::{key_def, shifted_key};
use crate::error::{Result, SeraError};

/// Most characters one selection read returns, whatever the caller asks.
const MAX_SELECTION_CHARS: usize = 100_000;

const SELECTION_JS: &str = r#"(() => {
  let el = document.activeElement;
  let doc = document;
  while (el) {
    if (el.shadowRoot && el.shadowRoot.activeElement) { el = el.shadowRoot.activeElement; continue; }
    let inner = null;
    try { inner = el.contentDocument; } catch (e) {}
    if (inner && inner.activeElement) { doc = inner; el = inner.activeElement; continue; }
    break;
  }
  if (el && el.tagName === 'INPUT' && (el.type === 'password' || /password/.test(el.autocomplete || ''))) {
    return JSON.stringify({password: true});
  }
  let text = '';
  if (el && (el.tagName === 'INPUT' || el.tagName === 'TEXTAREA') && typeof el.selectionStart === 'number') {
    text = el.value.substring(el.selectionStart, el.selectionEnd);
  } else {
    text = String(doc.getSelection() || '');
  }
  return JSON.stringify({text: text.slice(0, 100000)});
})()"#;

const SELECT_TEXT_JS: &str = r#"function(all) {
  if (this.tagName === 'INPUT' && this.type === 'password') return 'password';
  if (this.tagName === 'INPUT' || this.tagName === 'TEXTAREA') { this.focus(); this.select(); return 'ok'; }
  if (all && this.focus) this.focus();
  const range = this.ownerDocument.createRange();
  range.selectNodeContents(this);
  const selection = this.ownerDocument.getSelection();
  selection.removeAllRanges();
  selection.addRange(range);
  return 'ok';
}"#;

fn button_name(button: MouseButton) -> &'static str {
    match button {
        MouseButton::None => "none",
        MouseButton::Left => "left",
        MouseButton::Middle => "middle",
        MouseButton::Right => "right",
    }
}

/// The DevTools `buttons` bit of one button.
fn button_bit(button: MouseButton) -> u8 {
    match button {
        MouseButton::None => 0,
        MouseButton::Left => 1,
        MouseButton::Right => 2,
        MouseButton::Middle => 4,
    }
}

fn held_button(mask: u8) -> MouseButton {
    [MouseButton::Left, MouseButton::Right, MouseButton::Middle]
        .into_iter()
        .find(|button| mask & button_bit(*button) != 0)
        .unwrap_or(MouseButton::None)
}

/// Editor commands behind the usual shortcuts, which a synthetic key event
/// does not trigger by itself.
fn editing_command(key: &str, mods: Modifiers) -> Option<&'static str> {
    if !(mods.ctrl || mods.meta) || mods.alt {
        return None;
    }
    Some(match (key.to_ascii_lowercase().as_str(), mods.shift) {
        ("a", false) => "selectAll",
        ("c", false) => "copy",
        ("x", false) => "cut",
        ("v", false) => "paste",
        ("v", true) => "pasteAndMatchStyle",
        ("z", false) => "undo",
        ("z", true) | ("y", false) => "redo",
        _ => return None,
    })
}

fn finite(values: &[f64]) -> Result<()> {
    if values.iter().all(|value| value.is_finite()) {
        Ok(())
    } else {
        Err(SeraError::Validation("invalid pointer position".into()))
    }
}

impl ChromiumBackend {
    pub(super) async fn do_mouse(
        &self,
        action: MouseAction,
        x: f64,
        y: f64,
        button: MouseButton,
        count: u32,
        mods: Modifiers,
    ) -> Result<()> {
        finite(&[x, y])?;
        let session = self.active()?.session_id;
        let count = count.clamp(1, 3);
        let steps: &[&str] = match action {
            MouseAction::Move => &["mouseMoved"],
            MouseAction::Down => &["mousePressed"],
            MouseAction::Up => &["mouseReleased"],
            MouseAction::Click => &["mouseMoved", "mousePressed", "mouseReleased"],
        };
        let shown = match action {
            MouseAction::Move => "hover",
            _ => "click",
        };
        self.set_pointer(x, y, shown);
        let mut sent = false;
        for kind in steps {
            // A press can open a dialog; the rest has nowhere to go.
            if action == MouseAction::Click && self.live.dialog_on(&session) {
                break;
            }
            let (name, mask, clicks) = {
                let mut inner = self.live.lock();
                match *kind {
                    "mousePressed" => {
                        inner.buttons |= button_bit(button);
                        (button, inner.buttons, count)
                    }
                    "mouseReleased" => {
                        inner.buttons &= !button_bit(button);
                        (button, inner.buttons, count)
                    }
                    _ => (held_button(inner.buttons), inner.buttons, 0),
                }
            };
            let result = self
                .call(
                    "Input.dispatchMouseEvent",
                    json!({
                        "type": kind, "x": x, "y": y,
                        "button": button_name(name), "buttons": mask,
                        "clickCount": clicks, "modifiers": mods.bits(),
                    }),
                )
                .await;
            // An earlier step of this action opened a dialog just now.
            if sent && result.is_err() && self.live.dialog_on(&session) {
                break;
            }
            result?;
            sent = true;
        }
        if action == MouseAction::Move {
            self.live.probe_cursor(session, x, y);
        }
        Ok(())
    }

    pub(super) async fn do_wheel(
        &self,
        x: f64,
        y: f64,
        dx: f64,
        dy: f64,
        mods: Modifiers,
    ) -> Result<()> {
        finite(&[x, y, dx, dy])?;
        self.set_pointer(x, y, "scroll");
        let buttons = self.live.lock().buttons;
        self.call(
            "Input.dispatchMouseEvent",
            json!({
                "type": "mouseWheel", "x": x, "y": y, "deltaX": dx, "deltaY": dy,
                "buttons": buttons, "modifiers": mods.bits(),
            }),
        )
        .await?;
        Ok(())
    }

    pub(super) async fn do_press_chord(&self, key: &str, mods: Modifiers) -> Result<()> {
        let mut def = key_def(key)
            .ok_or_else(|| SeraError::Validation(format!("unsupported key '{key}'")))?;
        if mods.shift {
            def = shifted_key(def);
        }
        // With Ctrl, Alt or Meta held a key is a shortcut and types nothing.
        if mods.ctrl || mods.alt || mods.meta {
            def.text = None;
        }
        let base = json!({
            "key": def.key,
            "code": def.code,
            "windowsVirtualKeyCode": def.windows_virtual_key_code,
            "modifiers": mods.bits(),
        });
        let mut down = base.clone();
        down["type"] = json!(if def.text.is_some() {
            "keyDown"
        } else {
            "rawKeyDown"
        });
        if let Some(text) = &def.text {
            down["text"] = json!(text);
        }
        if let Some(command) = editing_command(&def.key, mods) {
            down["commands"] = json!([command]);
        }
        let session = self.active()?.session_id;
        self.call("Input.dispatchKeyEvent", down).await?;
        // The key may have opened a dialog; the release has nowhere to go.
        if self.live.dialog_on(&session) {
            return Ok(());
        }
        let mut up = base;
        up["type"] = json!("keyUp");
        if let Err(error) = self.call("Input.dispatchKeyEvent", up).await
            && !self.live.dialog_on(&session)
        {
            return Err(error);
        }
        Ok(())
    }

    pub(super) async fn do_selection_text(&self, max_chars: usize) -> Result<String> {
        let reply = self
            .call(
                "Runtime.evaluate",
                json!({"expression": SELECTION_JS, "returnByValue": true}),
            )
            .await?;
        let value: Value = reply["result"]["value"]
            .as_str()
            .and_then(|raw| serde_json::from_str(raw).ok())
            .ok_or_else(|| browser_error("the page did not report its selection"))?;
        if value["password"].as_bool() == Some(true) {
            return Err(SeraError::Validation(
                "text in a password field cannot be copied".into(),
            ));
        }
        let text = value["text"].as_str().unwrap_or_default();
        Ok(text
            .chars()
            .take(max_chars.min(MAX_SELECTION_CHARS))
            .collect())
    }

    /// An empty reference with `all` selects the whole page.
    pub(super) async fn do_select_text(&self, reference: &str, all: bool) -> Result<()> {
        if all && reference.is_empty() {
            self.act(
                "Runtime.evaluate",
                json!({"expression": "document.execCommand('selectAll')"}),
            )
            .await?;
            return Ok(());
        }
        let target = self.target_ref(reference)?;
        let object_id = self.object_id(&target).await?;
        let reply = self
            .act_on(&object_id, SELECT_TEXT_JS, vec![json!({"value": all})])
            .await?;
        if reply["result"]["value"] == "password" {
            return Err(SeraError::Validation(
                "a password field cannot be selected".into(),
            ));
        }
        Ok(())
    }
}
