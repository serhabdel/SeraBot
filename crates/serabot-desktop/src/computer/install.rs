//! Install, check and remove the one pinned DeskDive release.
//!
//! The address, size and SHA-256 are compiled in. Only `deskdive.exe` is taken
//! from the archive. Its own hash is recorded at install and checked again
//! before every launch. A `deskdive` found on `PATH` is never used, and nothing
//! updates it silently.

use std::fs::{self, File};
use std::io::{Cursor, Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use reqwest::blocking::Client;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use url::Url;

pub const VERSION: &str = "0.4.2";
pub const ASSET_URL: &str = "https://github.com/lymvista/DeskDive/releases/download/v0.4.2/deskdive-x86_64-pc-windows-msvc.zip";
pub const ASSET_SIZE: u64 = 6_525_609;
pub const ASSET_SHA256: &str = "1f327ca41c5c63f5c1246e41d80a4d2813bb3d4949fbf4a8949c67f90bc01003";
/// The only archive entry that is ever written to disk.
pub const EXE_NAME: &str = "deskdive.exe";

const RECORD_NAME: &str = "install.json";
/// Unpacked size limit, so a crafted archive cannot fill the disk.
const MAX_EXE_BYTES: u64 = 96 * 1024 * 1024;
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(180);

/// Hosts a GitHub release download may use, including its redirects.
const DOWNLOAD_HOSTS: [&str; 3] = [
    "github.com",
    "objects.githubusercontent.com",
    "release-assets.githubusercontent.com",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InstallError {
    Network,
    Http(u16),
    /// The download is not the pinned file (size or hash).
    Mismatch,
    /// The archive could not be read or holds no `deskdive.exe`.
    Archive,
    Storage,
}

impl std::fmt::Display for InstallError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Network => {
                f.write_str("DeskDive could not be downloaded. Check the internet connection and try again.")
            }
            Self::Http(code) => write!(
                f,
                "GitHub answered with error {code}, so DeskDive was not downloaded. Try again later."
            ),
            Self::Mismatch => f.write_str(
                "The download is not the DeskDive file SeraBot expects, so it was deleted. Nothing was installed. Try again, and tell the owner if it happens twice.",
            ),
            Self::Archive => f.write_str(
                "The DeskDive download could not be opened, so nothing was installed. Try again.",
            ),
            Self::Storage => f.write_str(
                "DeskDive could not be saved on this PC. Check the free disk space and try again.",
            ),
        }
    }
}

impl std::error::Error for InstallError {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InstallStatus {
    NotInstalled,
    Installed,
    /// The program changed since it was installed. It is never started.
    Changed,
}

/// Written next to the program at install.
#[derive(Serialize, Deserialize)]
struct Record {
    version: String,
    exe_sha256: String,
}

/// `%LOCALAPPDATA%\SeraBot\deskdive` (or the data folder off Windows, where it
/// is only used by tests).
pub fn default_root() -> Option<PathBuf> {
    crate::updater::downloads_dir()?
        .parent()
        .map(|dir| dir.join("deskdive"))
}

pub fn version_dir(root: &Path) -> PathBuf {
    root.join(VERSION)
}

pub fn exe_path(root: &Path) -> PathBuf {
    version_dir(root).join(EXE_NAME)
}

/// GitHub's own download hosts, over HTTPS on the normal port only.
pub fn allowed_download_url(url: &Url) -> bool {
    url.scheme() == "https"
        && url.port().is_none()
        && url.username().is_empty()
        && url.password().is_none()
        && url
            .host_str()
            .is_some_and(|host| DOWNLOAD_HOSTS.contains(&host))
}

/// Fetch the pinned archive into memory. `progress` gets 0 to 100.
pub fn download(progress: &dyn Fn(u8)) -> Result<Vec<u8>, InstallError> {
    let client = Client::builder()
        .user_agent("serabot-desktop")
        .https_only(true)
        .connect_timeout(Duration::from_secs(10))
        .timeout(DOWNLOAD_TIMEOUT)
        .redirect(reqwest::redirect::Policy::custom(|attempt| {
            if allowed_download_url(attempt.url()) && attempt.previous().len() < 5 {
                attempt.follow()
            } else {
                attempt.stop()
            }
        }))
        .build()
        .map_err(|_| InstallError::Network)?;
    let response = client
        .get(ASSET_URL)
        .send()
        .map_err(|_| InstallError::Network)?;
    let status = response.status();
    if !status.is_success() {
        return Err(InstallError::Http(status.as_u16()));
    }
    if response
        .content_length()
        .is_some_and(|length| length != ASSET_SIZE)
    {
        return Err(InstallError::Mismatch);
    }
    read_exact_size(response, ASSET_SIZE, progress)
}

/// Read a body that must be exactly `size` bytes long.
fn read_exact_size(
    body: impl Read,
    size: u64,
    progress: &dyn Fn(u8),
) -> Result<Vec<u8>, InstallError> {
    let mut reader = body.take(size + 1);
    let mut bytes = Vec::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = reader
            .read(&mut buffer)
            .map_err(|_| InstallError::Network)?;
        if read == 0 {
            break;
        }
        bytes.extend_from_slice(&buffer[..read]);
        progress((bytes.len() as u64 * 100 / size.max(1)).min(100) as u8);
    }
    if bytes.len() as u64 != size {
        return Err(InstallError::Mismatch);
    }
    Ok(bytes)
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes.iter().fold(String::new(), |mut out, byte| {
        let _ = write!(out, "{byte:02x}");
        out
    })
}

fn sha256_hex(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

fn sha256_reader(mut reader: impl Read) -> std::io::Result<String> {
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = reader.read(&mut buffer)?;
        if read == 0 {
            return Ok(hex(&hasher.finalize()));
        }
        hasher.update(&buffer[..read]);
    }
}

/// Check the downloaded archive against the pinned size and hash.
pub fn verify_archive(bytes: &[u8]) -> Result<(), InstallError> {
    verify_against(bytes, ASSET_SIZE, ASSET_SHA256)
}

fn verify_against(bytes: &[u8], size: u64, sha256: &str) -> Result<(), InstallError> {
    if bytes.len() as u64 == size && sha256_hex(bytes) == sha256 {
        Ok(())
    } else {
        Err(InstallError::Mismatch)
    }
}

/// The bytes of the entry named exactly `deskdive.exe`. Every other entry,
/// whatever its name, is ignored: no archive path ever reaches the disk.
fn extract_exe(archive: &[u8]) -> Result<Vec<u8>, InstallError> {
    let mut archive =
        zip::ZipArchive::new(Cursor::new(archive)).map_err(|_| InstallError::Archive)?;
    let entry = archive
        .by_name(EXE_NAME)
        .map_err(|_| InstallError::Archive)?;
    if !entry.is_file() || entry.size() > MAX_EXE_BYTES {
        return Err(InstallError::Archive);
    }
    let mut bytes = Vec::new();
    entry
        .take(MAX_EXE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| InstallError::Archive)?;
    if bytes.is_empty() || bytes.len() as u64 > MAX_EXE_BYTES {
        return Err(InstallError::Archive);
    }
    Ok(bytes)
}

/// Unpack a verified archive under `root` and record the program's hash.
fn install_verified(root: &Path, archive: &[u8]) -> Result<(), InstallError> {
    let exe = extract_exe(archive)?;
    let dir = version_dir(root);
    fs::create_dir_all(&dir).map_err(|_| InstallError::Storage)?;
    let part = dir.join(format!("{EXE_NAME}.part"));
    let written = File::create(&part).and_then(|mut file| {
        file.write_all(&exe)?;
        file.sync_all()
    });
    let record = Record {
        version: VERSION.to_owned(),
        exe_sha256: sha256_hex(&exe),
    };
    let saved = written
        .and_then(|()| fs::rename(&part, exe_path(root)))
        .and_then(|()| {
            let text = serde_json::to_string_pretty(&record).map_err(std::io::Error::other)?;
            fs::write(dir.join(RECORD_NAME), text)
        });
    if saved.is_err() {
        let _ = fs::remove_file(&part);
        return Err(InstallError::Storage);
    }
    Ok(())
}

/// Download, check and unpack. Nothing is left behind when a step fails.
pub fn install(root: &Path, progress: &dyn Fn(u8)) -> Result<(), InstallError> {
    let archive = download(progress)?;
    verify_archive(&archive)?;
    install_verified(root, &archive)
}

/// The installed program, checked against its recorded hash. The file stays
/// open, and on Windows it cannot be replaced while it is, so keep the value
/// until the process has started.
pub struct VerifiedExe {
    pub path: PathBuf,
    _guard: File,
}

fn open_locked(path: &Path) -> std::io::Result<File> {
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_SHARE_READ: u32 = 1;
        options.share_mode(FILE_SHARE_READ);
    }
    options.open(path)
}

/// Open the installed program and check it. `Err` says why it cannot be used.
pub fn verified_exe(root: &Path) -> Result<VerifiedExe, InstallStatus> {
    let path = exe_path(root);
    let mut file = open_locked(&path).map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            InstallStatus::NotInstalled
        } else {
            InstallStatus::Changed
        }
    })?;
    let record: Record = fs::read_to_string(version_dir(root).join(RECORD_NAME))
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .ok_or(InstallStatus::Changed)?;
    let actual = sha256_reader(&mut file).map_err(|_| InstallStatus::Changed)?;
    if record.version != VERSION || record.exe_sha256 != actual {
        return Err(InstallStatus::Changed);
    }
    Ok(VerifiedExe { path, _guard: file })
}

pub fn status(root: &Path) -> InstallStatus {
    match verified_exe(root) {
        Ok(_) => InstallStatus::Installed,
        Err(status) => status,
    }
}

/// Remove what SeraBot put there, by name. Anything else in the folder stays.
pub fn uninstall(root: &Path) -> Result<(), InstallError> {
    let dir = version_dir(root);
    let part = format!("{EXE_NAME}.part");
    let files = [
        dir.join(EXE_NAME),
        dir.join(part),
        dir.join(RECORD_NAME),
        root.join(super::config::FILE_NAME),
    ];
    for file in files {
        match fs::remove_file(&file) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => return Err(InstallError::Storage),
        }
    }
    // Only succeeds for empty folders, which is what is wanted.
    let _ = fs::remove_dir(&dir);
    let _ = fs::remove_dir(root);
    Ok(())
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    pub(crate) fn temp_root() -> PathBuf {
        std::env::temp_dir()
            .join(format!("serabot-deskdive-{}", uuid::Uuid::new_v4()))
            .join("deskdive")
    }

    fn cleanup(root: &Path) {
        if let Some(parent) = root.parent() {
            fs::remove_dir_all(parent).ok();
        }
    }

    fn archive(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for (name, bytes) in entries {
            writer
                .start_file(*name, zip::write::SimpleFileOptions::default())
                .unwrap();
            writer.write_all(bytes).unwrap();
        }
        writer.finish().unwrap().into_inner()
    }

    /// Install a synthetic program under `root`.
    pub(crate) fn install_fake(root: &Path, exe: &[u8]) {
        install_verified(root, &archive(&[(EXE_NAME, exe)])).unwrap();
    }

    fn files_under(dir: &Path) -> Vec<String> {
        let mut out = Vec::new();
        for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
            if entry.path().is_dir() {
                out.extend(files_under(&entry.path()));
            } else {
                out.push(entry.file_name().to_string_lossy().into_owned());
            }
        }
        out.sort();
        out
    }

    #[test]
    fn the_pin_is_well_formed_and_on_github() {
        let url = Url::parse(ASSET_URL).unwrap();
        assert!(allowed_download_url(&url));
        assert!(url.path().contains(&format!("/v{VERSION}/")));
        assert_eq!(ASSET_SHA256.len(), 64);
        assert!(ASSET_SHA256.bytes().all(|b| b.is_ascii_hexdigit()));
    }

    #[test]
    fn redirects_stay_on_github_over_https() {
        for good in [
            "https://github.com/lymvista/DeskDive/x",
            "https://objects.githubusercontent.com/x?sig=1",
            "https://release-assets.githubusercontent.com/x",
        ] {
            assert!(allowed_download_url(&Url::parse(good).unwrap()), "{good}");
        }
        for bad in [
            "http://github.com/x",
            "https://github.com.example.invalid/x",
            "https://example.invalid/x",
            "https://github.com:8443/x",
            "https://user@github.com/x",
            "https://raw.githubusercontent.com/x",
        ] {
            assert!(!allowed_download_url(&Url::parse(bad).unwrap()), "{bad}");
        }
    }

    #[test]
    fn a_wrong_size_or_hash_is_refused() {
        let bytes = b"synthetic archive";
        let good = sha256_hex(bytes);
        assert!(verify_against(bytes, bytes.len() as u64, &good).is_ok());
        assert_eq!(
            verify_against(bytes, 3, &good),
            Err(InstallError::Mismatch)
        );
        assert_eq!(
            verify_against(b"synthetic archivE", bytes.len() as u64, &good),
            Err(InstallError::Mismatch)
        );
        assert_eq!(verify_archive(bytes), Err(InstallError::Mismatch));
        // A body that is too long or too short never gets as far as the hash.
        assert!(read_exact_size(&bytes[..], bytes.len() as u64, &|_| {}).is_ok());
        assert_eq!(
            read_exact_size(&bytes[..], 5, &|_| {}),
            Err(InstallError::Mismatch)
        );
        assert_eq!(
            read_exact_size(&bytes[..], 500, &|_| {}),
            Err(InstallError::Mismatch)
        );
    }

    #[test]
    fn only_the_program_is_unpacked_from_an_archive_with_other_entries() {
        let root = temp_root();
        let bytes = archive(&[
            ("LICENSE-MIT", b"text"),
            ("extra.dll", b"not wanted"),
            (EXE_NAME, b"program"),
            ("sub/deskdive.exe", b"other"),
        ]);
        install_verified(&root, &bytes).unwrap();
        assert_eq!(fs::read(exe_path(&root)).unwrap(), b"program");
        assert_eq!(files_under(&root), ["deskdive.exe", "install.json"]);
        assert_eq!(status(&root), InstallStatus::Installed);
        cleanup(&root);
    }

    #[test]
    fn a_path_traversal_name_never_leaves_the_archive() {
        let root = temp_root();
        let bytes = archive(&[
            ("../deskdive.exe", b"evil"),
            ("..\\..\\evil.exe", b"evil"),
            ("/deskdive.exe", b"evil"),
        ]);
        assert_eq!(
            install_verified(&root, &bytes),
            Err(InstallError::Archive),
            "no entry has the exact name"
        );
        assert!(files_under(root.parent().unwrap()).is_empty());
        let bytes = archive(&[("../evil.exe", b"evil"), (EXE_NAME, b"program")]);
        install_verified(&root, &bytes).unwrap();
        assert_eq!(
            files_under(root.parent().unwrap()),
            ["deskdive.exe", "install.json"]
        );
        cleanup(&root);
    }

    #[test]
    fn a_broken_archive_is_refused() {
        let root = temp_root();
        assert_eq!(
            install_verified(&root, b"not a zip"),
            Err(InstallError::Archive)
        );
        assert_eq!(
            install_verified(&root, &archive(&[(EXE_NAME, b"")])),
            Err(InstallError::Archive)
        );
        assert_eq!(status(&root), InstallStatus::NotInstalled);
        cleanup(&root);
    }

    #[test]
    fn a_program_changed_after_install_is_not_used() {
        let root = temp_root();
        assert_eq!(status(&root), InstallStatus::NotInstalled);
        install_fake(&root, b"program");
        assert_eq!(verified_exe(&root).unwrap().path, exe_path(&root));
        fs::write(exe_path(&root), b"programX").unwrap();
        assert_eq!(status(&root), InstallStatus::Changed);
        assert!(verified_exe(&root).is_err());
        // Installing again repairs it; a missing record counts as changed.
        install_fake(&root, b"program");
        assert_eq!(status(&root), InstallStatus::Installed);
        fs::remove_file(version_dir(&root).join(RECORD_NAME)).unwrap();
        assert_eq!(status(&root), InstallStatus::Changed);
        cleanup(&root);
    }

    #[test]
    fn uninstall_removes_only_our_files() {
        let root = temp_root();
        install_fake(&root, b"program");
        super::super::config::write(&root, super::super::ControlMode::View).unwrap();
        fs::write(root.join("notes.txt"), "mine").unwrap();
        uninstall(&root).unwrap();
        assert_eq!(files_under(&root), ["notes.txt"]);
        assert_eq!(status(&root), InstallStatus::NotInstalled);
        // Nothing installed is not an error.
        uninstall(&root).unwrap();
        cleanup(&root);
    }
}
