//! Synthetic vaults for snapshots and tests. No value exists anywhere here.

use serabot_desktop::panel::{ImportPicker, VaultForm};
use serabot_desktop::session::Section;
use serabot_desktop::vault_import::ImportItem;
use serabot_desktop::{PasswordManager, VaultEntry, VaultKind, VaultPendingSecret, VaultSource};

use crate::app::{App, Scene, shell};

pub const SCENES: &[Scene] = &[
    ("vault", seed),
    ("vault-empty", |app| {
        seed(app);
        app.session.panel.vault.entries.clear();
        app.session.panel.vault.pending_secrets.clear();
    }),
    ("vault-loading", |app| {
        shell::signed_in(app, Section::Vault);
    }),
    ("vault-failed", |app| {
        shell::signed_in(app, Section::Vault);
        app.session.panel.vault.error = Some("The server did not answer.".into());
    }),
    ("vault-add", |app| {
        seed(app);
        app.session.panel.vault.form = Some(VaultForm::new());
    }),
    ("vault-delete", |app| {
        seed(app);
        app.session.panel.vault.confirm_delete = Some("venue-portal".into());
    }),
    ("vault-import", |app| {
        seed(app);
        let item = |title: &str, domain: Option<&str>| ImportItem {
            source: VaultSource::OnePassword,
            reference: format!("op://Team/{title}/password"),
            title: title.into(),
            vault: "Team".into(),
            username: Some("member@example.invalid".into()),
            domain: domain.map(str::to_owned),
            suggested_name: title.to_lowercase(),
        };
        app.session.panel.vault.import = Some(ImportPicker {
            source: VaultSource::OnePassword,
            items: vec![
                item("Portal", Some("portal.example.invalid")),
                item("Wiki", None),
            ],
            picked: vec![true, false],
            saving: false,
            error: None,
        });
    }),
];

fn entry(name: &str, kind: VaultKind, source: VaultSource, domains: &[&str]) -> VaultEntry {
    VaultEntry {
        name: name.into(),
        kind,
        source,
        reference: source
            .is_reference()
            .then(|| format!("op://Team/{name}/password")),
        username: (kind == VaultKind::Password).then(|| "member@example.invalid".into()),
        domains: domains.iter().map(|d| (*d).to_owned()).collect(),
        note: None,
        created_at: "2026-12-01T10:00:00Z".into(),
        updated_at: "2026-12-01T10:00:00Z".into(),
        last_used_at: Some("2026-12-22T08:12:00Z".into()),
    }
}

fn manager(id: &str, name: &str, configured: bool) -> PasswordManager {
    PasswordManager {
        id: id.into(),
        name: name.into(),
        configured,
        cli_found: configured,
        enabled: true,
        install_url: "https://example.invalid/cli".into(),
    }
}

fn seed(app: &mut App) {
    shell::signed_in(app, Section::Vault);
    let vault = &mut app.session.panel.vault;
    vault.loaded = true;
    vault.providers_loaded = true;
    vault.entries = vec![
        entry(
            "venue-portal",
            VaultKind::Password,
            VaultSource::Local,
            &["portal.example.invalid"],
        ),
        entry(
            "ledger-login",
            VaultKind::Password,
            VaultSource::OnePassword,
            &["ledger.example.invalid", "books.example.invalid"],
        ),
        entry("reports-key", VaultKind::ApiKey, VaultSource::Local, &[]),
    ];
    vault.pending_secrets = vec![VaultPendingSecret {
        card_id: "card-1".into(),
        conversation_id: "conversation-1".into(),
        name: "travel-site".into(),
        kind: VaultKind::Password,
        domains: vec!["travel.example.invalid".into()],
        created_at: "2026-12-23T08:00:00Z".into(),
    }];
    vault.providers = vec![
        manager("onepassword", "1Password", true),
        manager("protonpass", "Proton Pass", false),
    ];
}
