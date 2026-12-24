//! Signature and sender identity: what recipients see on every message.

use std::path::PathBuf;

use rune::{El, FileDialogOptions, TextEdit, Tx, col, el, row, text};
use rune_kit::{Button, ButtonVariant, Dialog, Kit, TextArea, TextInput};
use serabot_desktop::mail_view::format_sender_preview;
use serabot_desktop::{
    ApiClient, MailAccountStatus, MailDeliverabilityReport, MailIdentityRequest,
    MailIdentityResponse,
};

use super::actions::{ok, text_err, warn};
use super::jobs::call;
use super::logic::{
    MAX_SIG_HTML_CHARS, SIG_INLINE_UPLOAD_THRESHOLD_BYTES, SignatureFields,
    apply_signature_image_replacements, build_signature_html_and_plain, extract_data_uri_images,
    is_image_library_item, strip_html_tags,
};
use super::{Sheet, State};
use crate::app::{App, widgets};

const LOGO_CID: &str = "cid:signature-logo@serabot";

#[derive(Default)]
pub struct SignatureForm {
    pub source: bool,
    pub name: TextEdit,
    pub title: TextEdit,
    pub company: TextEdit,
    pub phone: TextEdit,
    pub website: TextEdit,
    pub html: TextEdit,
    pub plain: TextEdit,
    pub logo: Option<String>,
    /// Library images to pick from: `None` closed, `Some(None)` loading.
    pub library: Option<Option<Vec<(String, String)>>>,
    pub saving: bool,
    pub error: Option<String>,
}

impl SignatureForm {
    fn fields(&self) -> SignatureFields {
        SignatureFields {
            name: self.name.text.clone(),
            title: self.title.text.clone(),
            company: self.company.text.clone(),
            phone: self.phone.text.clone(),
            website: self.website.text.clone(),
        }
    }
}

#[derive(Default)]
pub struct SenderForm {
    pub from_name: TextEdit,
    pub from: TextEdit,
    pub reply_to: TextEdit,
    pub saving: bool,
    pub checking: bool,
    pub report: Option<MailDeliverabilityReport>,
    pub error: Option<String>,
}

fn account_status(m: &State) -> Option<&MailAccountStatus> {
    m.status
        .as_ref()?
        .accounts
        .iter()
        .find(|a| match &m.account {
            Some(label) => &a.account == label,
            None => a.account.is_empty(),
        })
}

fn edit(value: Option<&str>) -> TextEdit {
    TextEdit::new(value.unwrap_or_default().to_owned())
}

// ------------------------------------------------------------- signature ----

pub fn open_signature(app: &mut App) {
    let m = &mut app.ui.mail;
    let account = account_status(m);
    let html = account.and_then(|a| a.signature_html.clone());
    let form = SignatureForm {
        source: html.as_deref().is_some_and(|h| !h.trim().is_empty()),
        html: edit(html.as_deref()),
        plain: edit(account.and_then(|a| a.signature.as_deref())),
        logo: account.and_then(|a| a.signature_logo_hash.clone()),
        ..SignatureForm::default()
    };
    m.signature = form;
    m.show_folders = false;
    m.sheet = Some(Sheet::Signature);
}

fn set_source(app: &mut App, source: bool) {
    let f = &mut app.ui.mail.signature;
    if source && !f.source && f.html.text.trim().is_empty() {
        let (plain, html) =
            build_signature_html_and_plain(&f.fields(), f.logo.as_ref().map(|_| LOGO_CID));
        f.html = TextEdit::new(html);
        f.plain = TextEdit::new(plain);
    }
    f.source = source;
}

/// Turns large or first inline images into Library files referenced by `cid:`.
fn prepare_images(
    client: &ApiClient,
    html: String,
    mut logo: Option<String>,
) -> Result<(String, Option<String>), String> {
    let found = extract_data_uri_images(&html);
    let has_logo = html.contains(LOGO_CID);
    let mut length = html.len();
    let mut replacements = Vec::new();
    for (index, image) in found.into_iter().enumerate() {
        let primary = index == 0 && !has_logo;
        if !(primary
            || length > MAX_SIG_HTML_CHARS
            || image.bytes.len() > SIG_INLINE_UPLOAD_THRESHOLD_BYTES)
        {
            continue;
        }
        let reply = client
            .library_upload(&image.filename, &image.bytes)
            .map_err(text_err)?;
        let item = reply
            .item
            .ok_or("Uploaded signature image did not return a Library item.")?;
        let cid = if primary {
            logo = Some(item.id);
            LOGO_CID.to_owned()
        } else {
            format!("cid:sig-img-{}@serabot", item.id)
        };
        length = length.saturating_sub(image.val_end - image.val_start) + cid.len();
        replacements.push((image.val_start, image.val_end, cid));
    }
    Ok((
        apply_signature_image_replacements(&html, &replacements),
        logo,
    ))
}

type Stored = (String, String, Option<String>);

pub fn save_signature(app: &mut App) {
    let m = &mut app.ui.mail;
    let account = m.account.clone();
    let f = &mut m.signature;
    if f.saving {
        return;
    }
    f.saving = true;
    f.error = None;
    let logo = f.logo.clone();
    let source = f
        .source
        .then(|| (f.html.text.clone(), f.plain.text.clone()));
    let fields = f.fields();
    let acct = account.clone();
    call(
        app,
        "mail_update_signature",
        move |client| -> Result<Stored, String> {
            let (plain, html, logo) = match source {
                Some((html, plain)) => {
                    let (html, logo) = prepare_images(client, html, logo)?;
                    let plain = if plain.trim().is_empty() {
                        strip_html_tags(&html)
                    } else {
                        plain
                    };
                    (plain, html, logo)
                }
                None => {
                    let (plain, html) =
                        build_signature_html_and_plain(&fields, logo.as_ref().map(|_| LOGO_CID));
                    (plain, html, logo)
                }
            };
            client
                .mail_update_signature(
                    acct.as_deref(),
                    Some(plain.clone()),
                    Some(html.clone()),
                    logo.clone(),
                )
                .map_err(text_err)?;
            Ok((plain, html, logo))
        },
        move |app, res: Result<Stored, String>, _| match res {
            Ok((plain, html, logo)) => {
                let m = &mut app.ui.mail;
                m.signature.saving = false;
                if let Some(status) = m.status.as_mut() {
                    let label = account.unwrap_or_default();
                    if let Some(a) = status.accounts.iter_mut().find(|a| a.account == label) {
                        a.signature = Some(plain);
                        a.signature_html = Some(html);
                        a.signature_logo_hash = logo;
                    }
                }
                if m.sheet == Some(Sheet::Signature) {
                    m.sheet = None;
                }
                ok(app, "Signature saved.");
            }
            Err(err) => {
                app.ui.mail.signature.saving = false;
                app.ui.mail.signature.error = Some(err);
            }
        },
    );
}

fn toggle_logo_library(app: &mut App) {
    let f = &mut app.ui.mail.signature;
    if f.library.take().is_some() {
        return;
    }
    f.library = Some(None);
    call(
        app,
        "global_library",
        |c| c.global_library().map_err(text_err),
        |app, res, _| {
            let f = &mut app.ui.mail.signature;
            if f.library.is_none() {
                return;
            }
            match res {
                Ok(status) => {
                    f.library = Some(Some(
                        status
                            .items
                            .iter()
                            .filter(|i| is_image_library_item(i))
                            .take(30)
                            .map(|i| (i.id.clone(), i.label()))
                            .collect(),
                    ));
                }
                Err(err) => {
                    f.library = None;
                    f.error = Some(format!("Could not load the Library: {err}"));
                }
            }
        },
    );
}

pub fn upload_logo(app: &mut App, path: PathBuf) {
    call(
        app,
        "library_upload",
        move |client| {
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| "logo.png".to_owned());
            let bytes = std::fs::read(&path).map_err(|e| format!("{name}: {e}"))?;
            let reply = client.library_upload(&name, &bytes).map_err(text_err)?;
            reply
                .item
                .map(|i| i.id)
                .ok_or_else(|| "The upload returned no file.".to_owned())
        },
        |app, res: Result<String, String>, _| match res {
            Ok(hash) => {
                app.ui.mail.signature.logo = Some(hash);
                ok(app, "Logo uploaded to Library.");
            }
            Err(err) => warn(app, format!("Could not upload the logo: {err}")),
        },
    );
}

fn choose_logo(_: &mut App, tx: &mut Tx) {
    let options = FileDialogOptions {
        title: "Choose a logo".to_owned(),
        ..FileDialogOptions::default()
    }
    .filter("Images", &["png", "jpg", "jpeg", "gif", "webp"]);
    tx.open_file(options, |app: &mut App, choice, _| match choice {
        Ok(Some(path)) => upload_logo(app, path),
        Ok(None) => {}
        Err(err) => warn(app, err.to_string()),
    });
}

fn field(
    k: &Kit,
    label: &str,
    placeholder: &str,
    value: &TextEdit,
    lens: fn(&mut App) -> &mut TextEdit,
) -> El {
    row()
        .w_full()
        .items_center()
        .gap(8.0)
        .child(
            text(label.to_owned())
                .font(k.ty.ui)
                .color(k.c.text_muted)
                .w(92.0),
        )
        .child(
            TextInput::new(value)
                .on_edit(lens)
                .label(label)
                .placeholder(placeholder)
                .build(k)
                .grow(1.0),
        )
}

pub fn signature_dialog(s: &App, k: &Kit, layer: &mut Vec<El>) {
    let m = &s.ui.mail;
    let f = &m.signature;
    let mut body = col().w_full().gap(10.0).pr(8.0).child(widgets::muted(
        k,
        &format!("Account: {}", m.account.as_deref().unwrap_or("Default")),
    ));
    body = body.child(
        rune_kit::SegmentedControl::new(&["Fields", "HTML source"], Some(usize::from(f.source)))
            .label("How to write the signature")
            .on_pick(|s: &mut App, i, _| set_source(s, i == 1))
            .build(k),
    );
    if f.source {
        body = body
            .child(widgets::muted(k, "Signature HTML"))
            .child(
                TextArea::new(&f.html)
                    .auto_grow(5, 9)
                    .on_edit(|s: &mut App| &mut s.ui.mail.signature.html)
                    .label("Signature HTML")
                    .build(k)
                    .w_full(),
            )
            .child(widgets::muted(k, "Plain-text fallback"))
            .child(
                TextArea::new(&f.plain)
                    .auto_grow(2, 5)
                    .on_edit(|s: &mut App| &mut s.ui.mail.signature.plain)
                    .label("Plain-text fallback")
                    .build(k)
                    .w_full(),
            );
    } else {
        body = body
            .child(field(k, "Name", "Jane Doe", &f.name, |s| {
                &mut s.ui.mail.signature.name
            }))
            .child(field(k, "Title", "Head of Operations", &f.title, |s| {
                &mut s.ui.mail.signature.title
            }))
            .child(field(k, "Company", "Example Works", &f.company, |s| {
                &mut s.ui.mail.signature.company
            }))
            .child(field(k, "Phone", "+1 555 010 9999", &f.phone, |s| {
                &mut s.ui.mail.signature.phone
            }))
            .child(field(
                k,
                "Website",
                "https://works.example.invalid",
                &f.website,
                |s| &mut s.ui.mail.signature.website,
            ));
    }
    let mut logo = row()
        .w_full()
        .flex_wrap()
        .items_center()
        .gap(8.0)
        .child(
            Button::new("Logo from Library")
                .expanded(f.library.is_some())
                .on_press(toggle_logo_library)
                .build(k),
        )
        .child(Button::new("Upload logo").on_press(choose_logo).build(k));
    if f.logo.is_some() {
        logo = logo.child(widgets::muted(k, "Logo added")).child(
            Button::new("Remove logo")
                .variant(ButtonVariant::Ghost)
                .on_press(|s: &mut App| s.ui.mail.signature.logo = None)
                .build(k),
        );
    }
    body = body.child(logo);
    match &f.library {
        Some(None) => body = body.child(widgets::muted(k, "Loading Library\u{2026}")),
        Some(Some(items)) if items.is_empty() => {
            body = body.child(widgets::muted(k, "No images in your Library yet."));
        }
        Some(Some(items)) => {
            for (hash, name) in items {
                let pick = hash.clone();
                body = body.child(
                    Button::new(name.clone())
                        .variant(ButtonVariant::Ghost)
                        .pressed(f.logo.as_deref() == Some(hash.as_str()))
                        .on_press(move |s: &mut App| {
                            s.ui.mail.signature.logo = Some(pick.clone());
                            s.ui.mail.signature.library = None;
                        })
                        .build(k)
                        .key(format!("mail-logo-{hash}"))
                        .w_full(),
                );
            }
        }
        None => {}
    }
    let preview = if f.source {
        strip_html_tags(&f.html.text)
    } else {
        build_signature_html_and_plain(&f.fields(), None).0
    };
    body = body
        .child(el().w_full().h(1.0).fill(k.c.border_weak))
        .child(widgets::muted(k, "Preview (text form)"))
        .child(
            text(if preview.trim().is_empty() {
                "Nothing yet.".to_owned()
            } else {
                preview
            })
            .font(k.ty.ui)
            .color(k.c.text_base)
            .wrap()
            .w_full(),
        );
    if let Some(err) = &f.error {
        body = body.child(
            text(err.clone())
                .font(k.ty.ui)
                .color(k.c.danger.fg)
                .wrap()
                .w_full()
                .role("alert"),
        );
    }
    let footer = row()
        .w_full()
        .justify_end()
        .gap(8.0)
        .child(
            Button::new("Cancel")
                .on_press(|s: &mut App| s.ui.mail.sheet = None)
                .build(k),
        )
        .child(
            Button::new(if f.saving {
                "Saving\u{2026}"
            } else {
                "Save signature"
            })
            .variant(ButtonVariant::Submit)
            .disabled(f.saving)
            .on_press(save_signature)
            .build(k),
        );
    Dialog::new("mail-signature", "Signature")
        .open(true)
        .width(560.0)
        .child(
            widgets::scroll(k, "mail-signature-scroll", body)
                .h(360.0)
                .grow(0.0),
        )
        .footer(footer)
        .on_close(|s: &mut App| s.ui.mail.sheet = None)
        .build(k, layer);
}

// ----------------------------------------------------------------- sender ----

pub fn open_sender(app: &mut App) {
    let m = &mut app.ui.mail;
    let status = m.status.as_ref();
    let account = account_status(m);
    let form = SenderForm {
        from_name: edit(
            account
                .and_then(|a| a.from_name.as_deref())
                .or_else(|| status.and_then(|s| s.from_name.as_deref())),
        ),
        from: edit(account.and_then(|a| a.from.as_deref())),
        reply_to: edit(account.and_then(|a| a.reply_to.as_deref())),
        ..SenderForm::default()
    };
    m.sender = form;
    m.show_folders = false;
    m.sheet = Some(Sheet::Sender);
    check_delivery(app);
}

pub fn check_delivery(app: &mut App) {
    let account = app.ui.mail.account.clone();
    app.ui.mail.sender.checking = true;
    call(
        app,
        "mail_deliverability",
        move |c| c.mail_deliverability(account.as_deref()).map_err(text_err),
        |app, res, _| {
            let f = &mut app.ui.mail.sender;
            f.checking = false;
            match res {
                Ok(report) => f.report = Some(report),
                Err(err) => f.error = Some(format!("Could not check delivery: {err}")),
            }
        },
    );
}

pub fn save_sender(app: &mut App) {
    let account = app.ui.mail.account.clone();
    let f = &mut app.ui.mail.sender;
    if f.saving {
        return;
    }
    f.saving = true;
    f.error = None;
    let request = MailIdentityRequest {
        account: account.clone(),
        from_name: Some(f.from_name.text.trim().to_owned()),
        from: Some(f.from.text.trim().to_owned()),
        reply_to: Some(f.reply_to.text.trim().to_owned()),
    };
    call(
        app,
        "mail_update_identity",
        move |c| c.mail_update_identity(&request).map_err(text_err),
        move |app, res: Result<MailIdentityResponse, String>, _| match res {
            Ok(saved) => {
                let m = &mut app.ui.mail;
                m.sender.saving = false;
                if let Some(status) = m.status.as_mut() {
                    let label = account.clone().unwrap_or_default();
                    if let Some(a) = status.accounts.iter_mut().find(|a| a.account == label) {
                        a.from_name = saved.from_name.clone();
                        a.from = saved.from.clone();
                        a.reply_to = saved.reply_to.clone();
                    }
                    if label.is_empty() {
                        status.from_name = saved.from_name;
                        status.from = saved.from;
                        status.reply_to = saved.reply_to;
                    }
                }
                ok(app, "Sender settings saved.");
                check_delivery(app);
            }
            Err(err) => {
                app.ui.mail.sender.saving = false;
                app.ui.mail.sender.error = Some(err);
            }
        },
    );
}

pub fn sender_dialog(s: &App, k: &Kit, layer: &mut Vec<El>) {
    let m = &s.ui.mail;
    let f = &m.sender;
    let username = account_status(m)
        .and_then(|a| a.username.clone())
        .or_else(|| m.status.as_ref().and_then(|s| s.username.clone()));
    let (preview, _) = format_sender_preview(
        Some(&f.from_name.text),
        Some(&f.from.text),
        username.as_deref(),
    );
    let mut body = col()
        .w_full()
        .gap(10.0)
        .pr(8.0)
        .child(widgets::muted(
            k,
            &format!(
                "Account: {} \u{b7} Recipients see {preview}",
                m.account.as_deref().unwrap_or("Default")
            ),
        ))
        .child(field(
            k,
            "Display name",
            "Jane, Example Works",
            &f.from_name,
            |s| &mut s.ui.mail.sender.from_name,
        ))
        .child(widgets::muted(
            k,
            "Shown in recipients' inboxes instead of the raw login username.",
        ))
        .child(field(
            k,
            "From address",
            &format!(
                "Defaults to {}",
                username.as_deref().unwrap_or("your login")
            ),
            &f.from,
            |s| &mut s.ui.mail.sender.from,
        ))
        .child(field(
            k,
            "Reply-To",
            "Optional address for replies",
            &f.reply_to,
            |s| &mut s.ui.mail.sender.reply_to,
        ))
        .child(el().w_full().h(1.0).fill(k.c.border_weak))
        .child(
            row()
                .w_full()
                .items_center()
                .gap(8.0)
                .child(
                    widgets::section_title(k, "Inbox delivery and DNS health")
                        .grow(1.0)
                        .min_w(0.0),
                )
                .child(
                    Button::new(if f.checking {
                        "Checking\u{2026}"
                    } else {
                        "Re-check DNS"
                    })
                    .disabled(f.checking)
                    .on_press(check_delivery)
                    .build(k),
                ),
        );
    match &f.report {
        None if f.checking => {
            body = body.child(widgets::muted(
                k,
                "Checking SPF, DKIM, DMARC, MX, and alignment\u{2026}",
            ));
        }
        None => {}
        Some(report) => {
            body = body.child(widgets::muted(
                k,
                &format!(
                    "{} \u{b7} score {}/100 ({}){}",
                    report.domain,
                    report.score,
                    report.grade,
                    if report.is_hostinger {
                        " \u{b7} Hostinger presets applied"
                    } else {
                        ""
                    }
                ),
            ));
            for check in &report.checks {
                let color = match check.status.as_str() {
                    "pass" | "ok" => k.c.success.fg,
                    "fail" | "error" => k.c.danger.fg,
                    _ => k.c.warning.fg,
                };
                let mut detail = col()
                    .grow(1.0)
                    .min_w(0.0)
                    .gap(2.0)
                    .child(
                        text(check.label.clone())
                            .font(k.ty.ui_medium)
                            .color(k.c.text_base)
                            .wrap()
                            .w_full(),
                    )
                    .child(widgets::muted(k, &check.detail).w_full());
                if let Some(fix) = &check.fix {
                    detail = detail.child(widgets::muted(k, &format!("Fix: {fix}")).w_full());
                }
                body = body.child(
                    row()
                        .w_full()
                        .gap(8.0)
                        .items_start()
                        .child(
                            text(check.status.clone())
                                .font(k.ty.small_medium)
                                .color(color)
                                .w(52.0),
                        )
                        .child(detail),
                );
            }
        }
    }
    if let Some(err) = &f.error {
        body = body.child(
            text(err.clone())
                .font(k.ty.ui)
                .color(k.c.danger.fg)
                .wrap()
                .w_full()
                .role("alert"),
        );
    }
    let footer = row()
        .w_full()
        .justify_end()
        .gap(8.0)
        .child(
            Button::new("Close")
                .on_press(|s: &mut App| s.ui.mail.sheet = None)
                .build(k),
        )
        .child(
            Button::new(if f.saving {
                "Saving\u{2026}"
            } else {
                "Save sender settings"
            })
            .variant(ButtonVariant::Submit)
            .disabled(f.saving)
            .on_press(save_sender)
            .build(k),
        );
    Dialog::new("mail-sender", "Sender and delivery")
        .open(true)
        .width(560.0)
        .child(
            widgets::scroll(k, "mail-sender-scroll", body)
                .h(360.0)
                .grow(0.0),
        )
        .footer(footer)
        .on_close(|s: &mut App| s.ui.mail.sheet = None)
        .build(k, layer);
}
