//! Migration of legacy Windows credential files.
//!
//! Releases before this module resolved `account.json`, `identity.json` and
//! `device.key` from `%HOME%\.config\mcl`. On a normal Windows desktop
//! `%HOME%` is unset, so the path degraded to `.\.config\mcl` relative to the
//! process working directory. Launching from Explorer happened to work because
//! the working directory was the executable's writable folder; launching from
//! the Run key used a different, read-only directory and account saving failed
//! with `os error 5`.
//!
//! The canonical location is now [`mc_core::paths::config_dir`]. On Windows,
//! [`migrate_legacy_storage`] runs once per process before the app reads any
//! credentials, imports a legacy set into the roaming directory, and writes a
//! marker so a later sign-out cannot be undone by re-importing stale files.

#[cfg(windows)]
use std::ffi::OsString;
#[cfg(windows)]
use std::fs::OpenOptions;
#[cfg(windows)]
use std::io::Write as _;
#[cfg(windows)]
use std::path::{Path, PathBuf};
#[cfg(windows)]
use std::sync::OnceLock;
#[cfg(windows)]
use std::time::{SystemTime, UNIX_EPOCH};

#[cfg(windows)]
const LEGACY_CREDENTIAL_FILES: [&str; 3] = ["account.json", "identity.json", "device.key"];

#[cfg(windows)]
const MIGRATION_MARKER: &str = ".legacy-storage-migrated";

#[cfg(windows)]
type LegacyScore = (bool, usize, SystemTime);

/// Imports Windows credentials left in a legacy `.config\mcl` directory.
///
/// The operation is idempotent and runs at most once per process. It returns
/// `Ok(())` when there is nothing to migrate. Other platforms already used the
/// canonical `$HOME/.config/mcl` path and do no work.
///
/// # Errors
///
/// Returns a description of the first filesystem error when reading a legacy
/// credential, writing it into the roaming directory, or writing the migration
/// marker fails. Already copied files are rolled back before returning.
#[cfg(windows)]
pub fn migrate_legacy_storage() -> Result<(), String> {
    static MIGRATION: OnceLock<Result<(), String>> = OnceLock::new();
    MIGRATION
        .get_or_init(|| {
            let destination = mc_core::paths::config_dir();
            migrate_legacy_from(&destination, &legacy_config_dirs())
        })
        .clone()
}

/// Imports legacy credentials on platforms where the canonical path did not
/// change.
///
/// # Errors
///
/// Never fails; the `Result` matches the Windows signature.
#[cfg(not(windows))]
pub fn migrate_legacy_storage() -> Result<(), String> {
    Ok(())
}

#[cfg(windows)]
fn migrate_legacy_from(destination: &Path, candidates: &[PathBuf]) -> Result<(), String> {
    let marker = destination.join(MIGRATION_MARKER);
    if marker.exists() {
        return Ok(());
    }

    // The new location already holds credentials (for example when a fixed
    // build was run once before this migration existed). Never mix an
    // already-active identity with stale files from another directory.
    if LEGACY_CREDENTIAL_FILES
        .iter()
        .any(|name| destination.join(name).is_file())
    {
        return write_marker(destination);
    }

    let Some((source, present)) = select_legacy_source(candidates) else {
        return write_marker(destination);
    };

    std::fs::create_dir_all(destination).map_err(|error| {
        format!(
            "create credential directory {}: {error}",
            destination.display()
        )
    })?;

    let mut copied = Vec::new();
    for name in present {
        let from = source.join(name);
        let to = destination.join(name);
        match copy_new_file(&from, &to) {
            Ok(()) => copied.push(to),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => {
                // Do not leave a partial account/identity pair behind: a
                // half-imported legacy set could later be paired with fresh
                // credentials. The next launch retries from scratch.
                for path in copied {
                    let _ = std::fs::remove_file(path);
                }
                return Err(format!(
                    "copy legacy credential {} -> {}: {error}",
                    from.display(),
                    to.display()
                ));
            }
        }
    }
    write_marker(destination)
}

#[cfg(windows)]
fn write_marker(destination: &Path) -> Result<(), String> {
    std::fs::create_dir_all(destination).map_err(|error| {
        format!(
            "create credential directory {}: {error}",
            destination.display()
        )
    })?;
    let marker = destination.join(MIGRATION_MARKER);
    match OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&marker)
    {
        Ok(_) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
        Err(error) => Err(format!(
            "create migration marker {}: {error}",
            marker.display()
        )),
    }
}

#[cfg(windows)]
fn copy_new_file(from: &Path, to: &Path) -> std::io::Result<()> {
    let bytes = std::fs::read(from)?;
    let mut file = OpenOptions::new().write(true).create_new(true).open(to)?;
    if let Err(error) = file.write_all(&bytes) {
        drop(file);
        let _ = std::fs::remove_file(to);
        return Err(error);
    }
    Ok(())
}

#[cfg(windows)]
fn legacy_config_dirs() -> Vec<PathBuf> {
    let mut bases = Vec::new();
    if let Some(home) = env_path("HOME") {
        bases.push(home);
    }
    if let Some(profile) = env_path("USERPROFILE") {
        bases.push(profile);
    }
    if let (Some(drive), Some(home_path)) = (env_nonempty("HOMEDRIVE"), env_nonempty("HOMEPATH")) {
        let mut combined = drive;
        combined.push(home_path);
        bases.push(PathBuf::from(combined));
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        bases.push(dir.to_path_buf());
    }
    if let Ok(cwd) = std::env::current_dir() {
        bases.push(cwd);
    }

    let mut dirs: Vec<PathBuf> = Vec::new();
    for base in bases {
        // A Windows test install must never import the stable client's account.
        let dir = base.join(".config").join(mc_core::paths::APP_DIR);
        if !dirs.contains(&dir) {
            dirs.push(dir);
        }
    }
    dirs
}

#[cfg(windows)]
fn env_nonempty(name: &str) -> Option<OsString> {
    std::env::var_os(name).filter(|value| !value.is_empty())
}

#[cfg(windows)]
fn env_path(name: &str) -> Option<PathBuf> {
    env_nonempty(name).map(PathBuf::from)
}

#[cfg(windows)]
fn select_legacy_source(candidates: &[PathBuf]) -> Option<(PathBuf, Vec<&'static str>)> {
    let mut best: Option<(PathBuf, Vec<&'static str>, LegacyScore)> = None;
    for dir in candidates {
        let present: Vec<&'static str> = LEGACY_CREDENTIAL_FILES
            .iter()
            .copied()
            .filter(|name| dir.join(name).is_file())
            .collect();
        if present.is_empty() {
            continue;
        }
        let has_pair = present.contains(&"account.json") && present.contains(&"identity.json");
        let newest = present
            .iter()
            .filter_map(|name| std::fs::metadata(dir.join(name)).ok())
            .filter_map(|meta| meta.modified().ok())
            .max()
            .unwrap_or(UNIX_EPOCH);
        let score = (has_pair, present.len(), newest);
        if best
            .as_ref()
            .is_none_or(|(_, _, best_score)| score > *best_score)
        {
            best = Some((dir.clone(), present, score));
        }
    }
    best.map(|(dir, present, _)| (dir, present))
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn legacy_search_excludes_the_stable_profile() {
        let dirs = legacy_config_dirs();
        assert_ne!(dirs, Vec::<PathBuf>::new());
        for dir in dirs {
            assert!(dir.ends_with(Path::new(".config").join("mcl-windows")));
        }
    }
    use std::time::Duration;

    fn temp_dir(label: &str) -> PathBuf {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "mcl-storage-test-{label}-{}-{unique}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).expect("create test directory");
        dir
    }

    fn write_legacy(dir: &Path, name: &str, body: &str) {
        std::fs::create_dir_all(dir).expect("create legacy directory");
        std::fs::write(dir.join(name), body).expect("write legacy file");
    }

    #[test]
    fn migrates_legacy_credentials_and_marker_prevents_resurrection() {
        let root = temp_dir("migrate");
        let legacy = root.join("portable").join(".config").join("mcl");
        let destination = root.join("Roaming").join("mcl");
        write_legacy(&legacy, "account.json", "legacy-account");
        write_legacy(&legacy, "identity.json", "legacy-identity");
        write_legacy(&legacy, "device.key", "legacy-device-key");

        migrate_legacy_from(&destination, std::slice::from_ref(&legacy))
            .expect("migrate legacy files");
        assert_eq!(
            std::fs::read_to_string(destination.join("account.json")).unwrap(),
            "legacy-account"
        );
        assert_eq!(
            std::fs::read_to_string(destination.join("identity.json")).unwrap(),
            "legacy-identity"
        );
        assert_eq!(
            std::fs::read_to_string(destination.join("device.key")).unwrap(),
            "legacy-device-key"
        );
        assert!(destination.join(MIGRATION_MARKER).is_file());

        // Simulate a sign-out: deleting the migrated account must stay deleted.
        std::fs::remove_file(destination.join("account.json")).unwrap();
        migrate_legacy_from(&destination, &[legacy]).expect("second migration is a no-op");
        assert!(!destination.join("account.json").exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn selects_the_complete_legacy_set_over_an_incomplete_one() {
        let root = temp_dir("select");
        let incomplete = root.join("home").join(".config").join("mcl");
        let complete = root.join("portable").join(".config").join("mcl");
        write_legacy(&incomplete, "account.json", "incomplete");
        write_legacy(&complete, "account.json", "complete");
        write_legacy(&complete, "identity.json", "complete");

        let (source, present) =
            select_legacy_source(&[incomplete, complete.clone()]).expect("find a source");
        assert_eq!(source, complete);
        assert!(present.contains(&"account.json"));
        assert!(present.contains(&"identity.json"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn treats_newer_credentials_as_the_authoritative_legacy_set() {
        let root = temp_dir("newest");
        let older = root.join("a");
        let newer = root.join("b");
        write_legacy(&older, "account.json", "older");
        write_legacy(&older, "identity.json", "older");
        std::thread::sleep(Duration::from_millis(20));
        write_legacy(&newer, "account.json", "newer");
        write_legacy(&newer, "identity.json", "newer");

        let (source, _) = select_legacy_source(&[older, newer.clone()]).expect("find a source");
        assert_eq!(source, newer);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn existing_destination_credentials_are_never_overwritten_or_mixed() {
        let root = temp_dir("existing");
        let legacy = root.join("legacy");
        let destination = root.join("Roaming").join("mcl");
        write_legacy(&legacy, "account.json", "legacy-account");
        write_legacy(&legacy, "identity.json", "legacy-identity");
        write_legacy(&destination, "account.json", "current-account");

        migrate_legacy_from(&destination, &[legacy]).expect("skip legacy import");
        assert_eq!(
            std::fs::read_to_string(destination.join("account.json")).unwrap(),
            "current-account"
        );
        assert!(!destination.join("identity.json").exists());
        assert!(destination.join(MIGRATION_MARKER).is_file());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn unrelated_existing_files_do_not_block_migration() {
        let root = temp_dir("unrelated");
        let legacy = root.join("legacy");
        let destination = root.join("Roaming").join("mcl");
        write_legacy(&legacy, "account.json", "legacy-account");
        write_legacy(&legacy, "identity.json", "legacy-identity");
        write_legacy(&destination, "peers.json", "[]");

        migrate_legacy_from(&destination, &[legacy]).expect("migrate credentials");
        assert_eq!(
            std::fs::read_to_string(destination.join("peers.json")).unwrap(),
            "[]"
        );
        assert_eq!(
            std::fs::read_to_string(destination.join("account.json")).unwrap(),
            "legacy-account"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn absent_legacy_credentials_are_a_noop_that_still_marks_completion() {
        let root = temp_dir("absent");
        let destination = root.join("Roaming").join("mcl");
        migrate_legacy_from(&destination, &[root.join("missing")]).expect("nothing to migrate");
        assert!(destination.join(MIGRATION_MARKER).is_file());
        assert!(!destination.join("account.json").exists());
        let _ = std::fs::remove_dir_all(&root);
    }
}
