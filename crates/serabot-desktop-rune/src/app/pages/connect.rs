//! The signed-out window: server address, browser sign-in, invite code,
//! reconnecting and errors. It fills the window; there is no rail behind it.

use rune::{Cx, El, TextEdit, Tx, col, el, row, text};
use rune_kit::{Button, ButtonVariant, Kit, Spinner, TextInput};
use serabot_desktop::session::SignInPhase;

use crate::app::{App, Scene, theme, widgets};

const SERVER_ERROR: &str = "Use an https:// address. Plain http works only for localhost.";
const INVITE_ERROR: &str =
    "Invite codes must be 128 characters or fewer without control characters.";

#[derive(Default)]
pub struct State {
    server: TextEdit,
    invite: TextEdit,
}

pub const SCENES: &[Scene] = &[
    ("connect", |app| {
        app.session.server = "https://bot.example.invalid".into();
    }),
    ("connect-empty", |app| {
        app.session.server.clear();
    }),
    ("connect-restoring", |app| {
        app.session.server = "https://bot.example.invalid".into();
        app.session.connecting = true;
    }),
    ("connect-waiting", |app| {
        app.session.server = "https://bot.example.invalid".into();
        let sign_in = &mut app.session.sign_in;
        sign_in.phase = SignInPhase::Waiting;
        sign_in.link = Some("https://login.example.invalid/authorize?client=desktop-demo".into());
        sign_in.browser_opened = false;
    }),
    ("connect-failed", |app| {
        app.session.server = "http://bot.example.invalid".into();
        app.session.connect_error =
            Some("The server did not answer. Check the address and try again.".into());
        app.session.sign_in.show_invite = true;
        app.session.sign_in.error = Some("This invite code has already been used.".into());
    }),
];

fn banner(k: &Kit, message: &str, error: bool) -> El {
    let tone = if error { &k.c.danger } else { &k.c.warning };
    el()
        .w_full()
        .role(if error { "alert" } else { "status" })
        .padding(10.0)
        .radius(k.radius.md)
        .fill(tone.bg)
        .child(
            text(message.to_owned())
                .font(k.ty.ui)
                .color(tone.fg)
                .wrap(),
        )
}

fn field(k: &Kit, label: &str, input: El, hint: Option<(&str, bool)>) -> El {
    let mut body = col()
        .w_full()
        .gap(4.0)
        .child(text(label.to_owned()).font(k.ty.ui_medium).color(k.c.text_base))
        .child(input);
    if let Some((value, error)) = hint {
        let color = if error { k.c.danger.fg } else { k.c.text_muted };
        body = body.child(text(value.to_owned()).font(k.ty.small).color(color).wrap());
    }
    body
}

fn sign_in(s: &mut App) {
    if !s.session.sign_in.busy() && !s.session.connecting {
        s.session.start_sign_in();
    }
}

pub fn view(app: &App, k: &Kit, cx: &mut Cx<App>, _layer: &mut Vec<El>) -> El {
    let session = &app.session;
    let ui = &app.ui.connect;
    let phase = session.sign_in.phase;
    let busy = session.sign_in.busy() || session.connecting;
    let server = session.server.trim().to_owned();
    let server_invalid =
        !server.is_empty() && serabot_desktop::validate_endpoint(&server).is_err();
    let invite = &session.sign_in.invite_code;
    let invite_invalid = invite.chars().count() > 128 || invite.chars().any(char::is_control);
    let can_sign_in = !busy && !server.is_empty() && !server_invalid && !invite_invalid;

    let mut body = col()
        .w_full()
        .max_w(420.0)
        .gap(14.0)
        .padding(24.0)
        .child(
            col()
                .w_full()
                .gap(4.0)
                .child(
                    text(format!("SeraBot Desktop \u{b7} v{}", env!("CARGO_PKG_VERSION")))
                        .font(k.ty.small)
                        .color(k.c.text_muted),
                )
                .child(
                    text("SeraBot")
                        .font(theme::PAGE_TITLE)
                        .color(k.c.text_base)
                        .role("heading"),
                )
                .child(widgets::muted(k, "Sign in to your private bot workspace")),
        );

    let mut input = TextInput::new(&ui.server)
        .placeholder("https://bot.seradyx.tech")
        .label("Server")
        .on_edit(|s: &mut App| &mut s.ui.connect.server)
        .on_change(|s: &mut App, _: &mut Tx| {
            s.session.server = s.ui.connect.server.text.clone();
        })
        .on_submit(|s: &mut App, _: &mut Tx| {
            let server = s.session.server.trim().to_owned();
            if !server.is_empty() && serabot_desktop::validate_endpoint(&server).is_ok() {
                sign_in(s);
            }
        })
        .invalid(server_invalid);
    if busy {
        input = input.read_only(true);
    }
    let input = el()
        .key("connect-server")
        .w_full()
        .on_mount(|s: &mut App, _| s.ui.connect.server = TextEdit::new(&s.session.server))
        .child(input.build(k));
    body = body.child(field(
        k,
        "Server",
        input,
        server_invalid.then_some((SERVER_ERROR, true)),
    ));

    if session.connecting && phase == SignInPhase::Idle {
        body = body.child(
            row()
                .w_full()
                .role("status")
                .items_center()
                .gap(8.0)
                .child(Spinner::new().build(k))
                .child(widgets::muted(k, "Checking your saved session\u{2026}")),
        );
    }
    if phase == SignInPhase::Waiting {
        body = body.child(widgets::muted(
            k,
            "Finish signing in in your browser, then come back here.",
        ));
        if !session.sign_in.browser_opened
            && let Some(link) = session.sign_in.link.clone()
        {
            let copy = link.clone();
            body = body
                .child(widgets::muted(
                    k,
                    "Your browser did not open. Open this link to finish signing in:",
                ))
                .child(
                    text(link)
                        .font(k.ty.small)
                        .color(k.c.text_accent)
                        .truncate()
                        .w_full(),
                )
                .child(
                    row().child(
                        Button::new("Copy link")
                            .variant(ButtonVariant::Neutral)
                            .on_press(move |_: &mut App, tx: &mut Tx| tx.copy(copy.clone()))
                            .build(k),
                    ),
                );
        }
    }
    if let Some(notice) = session.sign_in.notice.as_deref() {
        body = body.child(banner(k, notice, false));
    }
    if let Some(error) = session.sign_in.error.as_deref() {
        body = body.child(banner(k, error, true));
    }
    if let Some(error) = session.connect_error.as_deref() {
        body = body.child(banner(k, error, true));
    }

    if session.sign_in.show_invite {
        let mut invite_input = TextInput::new(&ui.invite)
            .placeholder("Invite code")
            .label("Invite code")
            .on_edit(|s: &mut App| &mut s.ui.connect.invite)
            .on_change(|s: &mut App, _: &mut Tx| {
                s.session.sign_in.invite_code = s.ui.connect.invite.text.clone();
            })
            .invalid(invite_invalid);
        if busy {
            invite_input = invite_input.read_only(true);
        }
        let mut line = row().w_full().items_center().gap(8.0).child(
            el()
                .key("connect-invite")
                .grow(1.0)
                .min_w(0.0)
                .on_mount(|s: &mut App, _| {
                    s.ui.connect.invite = TextEdit::new(&s.session.sign_in.invite_code);
                })
                .child(invite_input.build(k)),
        );
        if !busy {
            line = line.child(
                Button::new("Remove")
                    .variant(ButtonVariant::Ghost)
                    .on_press(|s: &mut App| {
                        s.session.sign_in.invite_code.clear();
                        s.session.sign_in.show_invite = false;
                        s.ui.connect.invite = TextEdit::new("");
                    })
                    .build(k),
            );
        }
        let hint = if invite_invalid {
            (INVITE_ERROR, true)
        } else {
            ("Only needed the first time", false)
        };
        body = body.child(field(k, "Invite code", line, Some(hint)));
    }

    let primary = match phase {
        SignInPhase::Starting => "Opening browser\u{2026}",
        SignInPhase::Waiting => "Waiting for browser\u{2026}",
        SignInPhase::Idle => "Sign in with Microsoft",
    };
    let mut actions = row().w_full().gap(8.0).items_center().flex_wrap().child(
        Button::new(primary)
            .variant(ButtonVariant::Submit)
            .disabled(!can_sign_in)
            .on_press(sign_in)
            .build(k),
    );
    if phase != SignInPhase::Idle {
        actions = actions.child(
            Button::new("Cancel")
                .variant(ButtonVariant::Neutral)
                .on_press(|s: &mut App| s.session.cancel_sign_in())
                .build(k),
        );
    }
    if session.has_saved_session() && !session.connecting && phase == SignInPhase::Idle {
        actions = actions.child(
            Button::new("Try again")
                .variant(ButtonVariant::Neutral)
                .on_press(|s: &mut App| s.session.connect_now())
                .build(k),
        );
    }
    body = body.child(actions);
    if server.is_empty() {
        body = body.child(widgets::muted(k, "Enter the server address to sign in."));
    }

    let dark = app.dark(cx.system_dark());
    let mut extras = row().w_full().gap(8.0).items_center().flex_wrap();
    if !session.sign_in.show_invite {
        extras = extras.child(
            Button::new("I have an invite code")
                .variant(ButtonVariant::Ghost)
                .on_press(|s: &mut App| s.session.sign_in.show_invite = true)
                .build(k),
        );
    }
    extras = extras.child(
        Button::new(if dark { "Light theme" } else { "Dark theme" })
            .variant(ButtonVariant::Ghost)
            .on_press(|s: &mut App| {
                let next = s.session.theme.toggled();
                s.session.set_theme(next);
            })
            .build(k),
    );
    body = body.child(extras).child(
        text(
            "Your session is kept in Windows Credential Manager. Only the server address and \
             theme are written to settings.json.",
        )
        .font(k.ty.small)
        .color(k.c.text_muted)
        .wrap(),
    );

    col().w_full().h_full().fill(k.c.bg_base).child(widgets::scroll(
        k,
        "connect-scroll",
        col().w_full().items_center().py(24.0).child(body),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::shell::test_support::{press, renders, runtime, shows};
    use serabot_desktop::session::Theme;

    #[test]
    fn every_scene_draws() {
        renders(SCENES);
    }

    #[test]
    fn the_invite_field_opens_and_closes() {
        let mut rt = runtime(SCENES[0].1, (920.0, 620.0), Theme::Dark);
        press(&mut rt, "I have an invite code");
        assert!(rt.state.session.sign_in.show_invite);
        assert!(shows(&rt, "Only needed the first time"));
        press(&mut rt, "Remove");
        assert!(!rt.state.session.sign_in.show_invite);
    }

    #[test]
    fn a_plain_http_address_is_explained() {
        let rt = runtime(SCENES[4].1, (920.0, 620.0), Theme::Light);
        assert!(shows(&rt, "Use an https:// address"));
        assert!(shows(&rt, "already been used"));
    }

    #[test]
    fn a_blocked_browser_shows_the_link_and_cancel_ends_the_wait() {
        let mut rt = runtime(SCENES[3].1, (920.0, 620.0), Theme::Dark);
        assert!(shows(&rt, "Your browser did not open"));
        press(&mut rt, "Cancel");
        assert_eq!(rt.state.session.sign_in.phase, SignInPhase::Idle);
    }
}
