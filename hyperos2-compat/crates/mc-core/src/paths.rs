//! Per-user storage locations shared by the daemon, FFI and desktop shells.
//!
//! These paths must never be resolved relative to the process working
//! directory: a Windows login-time autostart process normally starts in an
//! unrelated (and often read-only) directory such as `System32`.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// Directory name under the platform's per-user configuration root.
#[cfg(windows)]
pub const APP_DIR: &str = "mcl-windows";
/// Directory name on other platforms.
#[cfg(not(windows))]
pub const APP_DIR: &str = "mcl";

/// Inbox below the Windows user's Downloads directory for this build.
#[cfg(windows)]
pub const WINDOWS_INBOX: &str = "MiConnectWindows";

/// Returns the absolute per-user configuration directory for mcl.
///
/// * Windows: `%APPDATA%\mcl-windows` (Roaming), falling back to the same location
///   derived from `%USERPROFILE%` or `%HOMEDRIVE%%HOMEPATH%`.
/// * macOS / Unix: `$HOME/.config/mcl`.
///
/// If none of the platform's home variables exist, the absolute system temp
/// directory is used as a last resort so a missing environment variable can
/// never turn a credential path into a relative working-directory path.
#[must_use]
pub fn config_dir() -> PathBuf {
    resolve_config_dir(|name| std::env::var_os(name), &std::env::temp_dir())
}

fn resolve_config_dir(lookup: impl Fn(&str) -> Option<OsString>, fallback: &Path) -> PathBuf {
    let absolute = |name: &str| {
        lookup(name)
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
    };

    #[cfg(windows)]
    {
        if let Some(base) = absolute("APPDATA") {
            return base.join(APP_DIR);
        }
        if let Some(profile) = absolute("USERPROFILE") {
            return profile.join("AppData").join("Roaming").join(APP_DIR);
        }
        if let (Some(drive), Some(home_path)) = (
            lookup("HOMEDRIVE").filter(|value| !value.is_empty()),
            lookup("HOMEPATH").filter(|value| !value.is_empty()),
        ) {
            let mut combined = drive;
            combined.push(home_path);
            let profile = PathBuf::from(combined);
            if profile.is_absolute() {
                return profile.join("AppData").join("Roaming").join(APP_DIR);
            }
        }
        fallback.join(APP_DIR)
    }

    #[cfg(not(windows))]
    {
        if let Some(home) = absolute("HOME") {
            return home.join(".config").join(APP_DIR);
        }
        fallback.join(APP_DIR)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn lookup(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<OsString> {
        let values: HashMap<String, OsString> = pairs
            .iter()
            .map(|(key, value)| ((*key).to_owned(), OsString::from(value)))
            .collect();
        move |key| values.get(key).cloned()
    }

    #[test]
    fn windows_prefers_roaming_appdata_over_home() {
        if !cfg!(windows) {
            return;
        }
        let path = resolve_config_dir(
            lookup(&[
                ("APPDATA", r"C:\Users\tester\AppData\Roaming"),
                ("USERPROFILE", r"C:\Users\tester"),
                ("HOME", r"C:\Users\tester"),
            ]),
            Path::new(r"C:\Temp"),
        );
        assert_eq!(
            path,
            PathBuf::from(r"C:\Users\tester\AppData\Roaming").join("mcl-windows")
        );
    }

    #[test]
    fn windows_uses_userprofile_when_appdata_is_missing() {
        if !cfg!(windows) {
            return;
        }
        let path = resolve_config_dir(
            lookup(&[("USERPROFILE", r"C:\Users\tester")]),
            Path::new(r"C:\Temp"),
        );
        assert_eq!(
            path,
            PathBuf::from(r"C:\Users\tester")
                .join("AppData")
                .join("Roaming")
                .join("mcl-windows")
        );
        assert!(path.is_absolute());
    }

    #[test]
    fn windows_never_falls_back_to_the_working_directory() {
        if !cfg!(windows) {
            return;
        }
        // Reproduces Explorer/autostart environments without HOME or APPDATA.
        let fallback = Path::new(r"C:\Temp");
        let path = resolve_config_dir(lookup(&[("HOME", r"C:\Users\tester")]), fallback);
        assert_eq!(path, fallback.join("mcl-windows"));
        assert!(path.is_absolute());
    }

    #[test]
    fn unix_uses_dot_config_under_home() {
        if cfg!(windows) {
            return;
        }
        let path = resolve_config_dir(
            lookup(&[("HOME", "/home/tester"), ("APPDATA", "/ignored")]),
            Path::new("/tmp"),
        );
        assert_eq!(path, PathBuf::from("/home/tester/.config/mcl"));
    }

    #[test]
    fn unix_missing_home_uses_the_absolute_fallback() {
        if cfg!(windows) {
            return;
        }
        let path = resolve_config_dir(lookup(&[]), Path::new("/tmp"));
        assert_eq!(path, PathBuf::from("/tmp/mcl"));
        assert!(path.is_absolute());
    }
}
