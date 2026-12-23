//! Appearance, notifications, chat, voice and the Mem0 card under Memory.

use rune::{El, TextEdit, col};
use rune_kit::{ButtonVariant, Kit};

use serabot_desktop::creds::UiPrefs;
use serabot_desktop::session::Theme;

use super::ui::{self, Tone};
use super::{Confirm, safety, watch};
use crate::app::App;

#[derive(Default)]
pub struct Forms {
    tts: TextEdit,
    voice_id: TextEdit,
    ocr: TextEdit,
    mem0_key: TextEdit,
}

fn pref(app: &mut App, change: impl FnOnce(&mut UiPrefs)) {
    let mut prefs = app.session.prefs.clone();
    change(&mut prefs);
    app.session.set_prefs(prefs);
}

pub fn appearance(app: &App, k: &Kit) -> Vec<El> {
    let prefs = &app.session.prefs;
    let theme = match app.session.theme {
        Theme::Light => 0,
        Theme::Dark => 1,
        Theme::System => 2,
    };
    let size = match prefs.text_size.as_str() {
        "small" => 0,
        "large" => 2,
        _ => 1,
    };
    vec![ui::card(
        k,
        "Look",
        "Saved on this computer.",
        vec![],
        vec![
            ui::choices(
                k,
                "theme",
                "Theme",
                &["Light", "Dark", "Same as my computer"],
                Some(theme),
                |s: &mut App, i, _| {
                    s.session.set_theme(match i {
                        0 => Theme::Light,
                        1 => Theme::Dark,
                        _ => Theme::System,
                    })
                },
            ),
            ui::choices(
                k,
                "text-size",
                "Text size",
                &["Small", "Normal", "Large"],
                Some(size),
                |s: &mut App, i, _| {
                    pref(s, |p| {
                        p.text_size = ["small", "normal", "large"][i.min(2)].into();
                    })
                },
            ),
            ui::divider(k),
            ui::toggle(
                k,
                "reduce-motion",
                "Reduce motion",
                "Turn off panel transitions and subtle animations.",
                prefs.reduce_motion,
                |s| pref(s, |p| p.reduce_motion = !p.reduce_motion),
            ),
            ui::toggle(
                k,
                "handwritten",
                "Handwritten notes",
                if prefs.handwritten_notes {
                    "Short side notes from bots use a handwriting font."
                } else {
                    "Side notes from bots read as ordinary paragraphs."
                },
                prefs.handwritten_notes,
                |s| pref(s, |p| p.handwritten_notes = !p.handwritten_notes),
            ),
        ],
    )]
}

pub fn notifications(app: &App, k: &Kit) -> Vec<El> {
    vec![ui::card(
        k,
        "Notifications",
        "",
        vec![],
        vec![ui::toggle(
            k,
            "notify-approvals",
            "Tell me when a bot is waiting for my OK",
            "A message appears in the app when an approval is waiting.",
            app.session.prefs.notify_approvals,
            |s| pref(s, |p| p.notify_approvals = !p.notify_approvals),
        )],
    )]
}

pub fn chat(app: &App, k: &Kit) -> Vec<El> {
    let enter = app.session.prefs.enter_sends;
    let mut shortcuts = vec![
        ui::kv(
            k,
            "Send message",
            if enter { "Enter" } else { "Ctrl + Enter" },
        ),
        ui::kv(k, "New line", if enter { "Shift + Enter" } else { "Enter" }),
        ui::kv(k, "Command palette", "Ctrl + K"),
        ui::kv(k, "Settings", "Ctrl + ,"),
    ];
    shortcuts.insert(
        0,
        ui::toggle(
            k,
            "enter-sends",
            "Press Enter to send",
            if enter {
                "Shift + Enter adds a new line."
            } else {
                "Ctrl + Enter sends. Enter adds a new line."
            },
            enter,
            |s| pref(s, |p| p.enter_sends = !p.enter_sends),
        ),
    );
    vec![
        ui::card(k, "Writing", "", vec![], shortcuts),
        safety::limits_card(app, k),
    ]
}

fn ready_chip(k: &Kit, label: &str, ready: bool) -> El {
    if ready {
        ui::chip(k, Tone::Ok, format!("{label} ready"))
    } else {
        ui::chip(k, Tone::Muted, format!("{label} off"))
    }
}

fn fill_voice(app: &mut App) {
    let voice = &app.session.voice;
    let forms = &mut app.ui.settings.prefs;
    forms.tts = TextEdit::new(voice.tts_model.clone());
    forms.voice_id = TextEdit::new(voice.voice_id.clone());
    forms.ocr = TextEdit::new(voice.ocr_model.clone());
}

/// Copies the typed names into the session, then asks it to save them.
fn save_voice(app: &mut App) {
    let forms = &app.ui.settings.prefs;
    let (tts, id, ocr) = (
        forms.tts.text.clone(),
        forms.voice_id.text.clone(),
        forms.ocr.text.clone(),
    );
    app.session.voice.tts_model = tts;
    app.session.voice.voice_id = id;
    app.session.voice.ocr_model = ocr;
    watch(app);
    app.session.save_voice();
}

pub fn voice(app: &App, k: &Kit) -> Vec<El> {
    let session = &app.session;
    let voice = &session.voice;
    let forms = &app.ui.settings.prefs;
    let mut blocks = Vec::new();
    if let Some(error) = &session.admin_error {
        blocks.push(ui::error(k, error));
    }
    if let Some(done) = &session.admin_notice {
        blocks.push(ui::notice(k, done));
    }
    let refresh = ui::row_button(
        k,
        "voice-refresh".into(),
        if voice.loaded { "Refresh" } else { "Load" },
        ButtonVariant::Ghost,
        !voice.loading,
        |s| {
            watch(s);
            s.session.load_voice();
        },
    );
    if !voice.loaded {
        let body = if voice.loading {
            ui::skeleton(k)
        } else {
            ui::small(k, "Voice settings are not loaded yet. Press Load.")
        };
        blocks.push(ui::card(k, "Voice", "", vec![refresh], vec![body]));
        return blocks;
    }
    let mut body = vec![ui::once("voice-fill".into(), |s, _| fill_voice(s))];
    body.push(ui::actions(vec![
        ready_chip(k, "Speech-to-text", voice.stt_ready),
        ready_chip(k, "Voice replies", voice.tts_ready),
        ready_chip(k, "Scanned pages", voice.ocr_ready),
    ]));
    for (label, detail) in [
        ("Speech-to-text", &voice.stt_detail),
        ("Voice replies", &voice.tts_detail),
        ("Scanned pages", &voice.ocr_detail),
    ] {
        if let Some(detail) = detail {
            body.push(ui::kv(k, label, detail.clone()));
        }
    }
    body.push(ui::divider(k));
    body.push(ui::kv(
        k,
        "Speech-to-text model",
        if voice.stt_model.is_empty() {
            "Set on the server".to_owned()
        } else {
            voice.stt_model.clone()
        },
    ));
    body.push(ui::field(
        k,
        "Speech model",
        &forms.tts,
        "Model that reads replies aloud",
        |s| &mut s.ui.settings.prefs.tts,
    ));
    body.push(ui::field(
        k,
        "Voice id",
        &forms.voice_id,
        "Which voice to use",
        |s| &mut s.ui.settings.prefs.voice_id,
    ));
    body.push(ui::field(
        k,
        "OCR model",
        &forms.ocr,
        "Model that reads scanned pages",
        |s| &mut s.ui.settings.prefs.ocr,
    ));
    body.push(ui::toggle(
        k,
        "ocr-enabled",
        "Read text in scanned pages",
        "",
        voice.ocr_enabled,
        |s| s.session.voice.ocr_enabled = !s.session.voice.ocr_enabled,
    ));
    body.push(ui::choices(
        k,
        "reply-mode",
        "Reply style",
        &["Text", "Voice"],
        Some(usize::from(voice.reply_mode == "voice")),
        |s: &mut App, i, _| {
            s.session.voice.reply_mode = if i == 1 { "voice" } else { "text" }.into();
        },
    ));
    if voice.max_speech_chars > 0 {
        body.push(ui::small(
            k,
            format!(
                "Voice replies stop at {} characters. Longer answers are sent as text.",
                voice.max_speech_chars
            ),
        ));
    }
    body.push(ui::actions(vec![ui::button(
        k,
        "Save voice settings",
        ButtonVariant::Submit,
        session.can_admin() && !voice.loading,
        save_voice,
    )]));
    blocks.push(ui::card(
        k,
        "Voice",
        "Speech in, speech out and scanned pages.",
        vec![refresh],
        body,
    ));
    blocks
}

/// The Mem0 card shown under Memory when the server offers Mem0.
pub fn mem0(app: &App, k: &Kit) -> Option<El> {
    let state = &app.session.state;
    let view = state.memory_settings.as_ref()?;
    if !view.mem0.available {
        return None;
    }
    let aside = if view.mem0.configured {
        ui::chip(k, Tone::Ok, "Key saved")
    } else {
        ui::chip(k, Tone::Muted, "No key")
    };
    let mut body = col().w_full().gap(8.0);
    if let Some(error) = &state.memory_settings_error {
        body = body.child(ui::error(k, error));
    }
    let forms = &app.ui.settings.prefs;
    body = body.child(
        rune_kit::TextInput::new(&forms.mem0_key)
            .label("Mem0 API key")
            .placeholder("Paste a Mem0 API key")
            .secure()
            .width(None)
            .on_edit(|s: &mut App| &mut s.ui.settings.prefs.mem0_key)
            .build(k)
            .key("input-mem0-key"),
    );
    let mut buttons = vec![ui::button(
        k,
        "Save key",
        ButtonVariant::Neutral,
        !forms.mem0_key.text.trim().is_empty(),
        |s| {
            let key = zeroize::Zeroizing::new(s.ui.settings.prefs.mem0_key.text.clone());
            s.ui.settings.prefs.mem0_key = TextEdit::default();
            watch(s);
            s.session.save_mem0_key(&key);
        },
    )];
    if view.mem0.configured {
        buttons.push(ui::ghost(k, "Remove key", |s| {
            s.ui.settings.confirm = Some(Confirm::DeleteMem0Key)
        }));
    }
    body = body.child(ui::actions(buttons));
    Some(ui::card(k, "Mem0", "", vec![aside], vec![body]))
}
