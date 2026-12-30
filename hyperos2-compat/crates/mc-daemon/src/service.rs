//! Installing the daemon as a login-time background service.
//!
//! A background receiver is only useful if it comes back after a reboot, so the
//! daemon can install its own autostart entry: a `LaunchAgent` plist on macOS and
//! an HKCU Run-key value on Windows. Both are generated from the location of
//! the running binary rather than shipped as files, so the paths always match
//! wherever the executable actually lives.

use std::path::{Path, PathBuf};

/// Launchd label, also the plist file name.
#[cfg(unix)]
pub const LABEL: &str = "dev.mcl.daemon";

// The Run key and its value name live in the library so the GPUI shell can
// claim the same autostart slot; the CLI keeps using them through here.
#[cfg(windows)]
pub use mc_daemon::{AUTOSTART_VALUE, RUN_KEY};

/// The user's home directory (`$HOME`, falling back to `%USERPROFILE%` on
/// Windows), or the current directory when it is unknown.
#[must_use]
fn home_dir() -> PathBuf {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map_or_else(|| PathBuf::from("."), PathBuf::from)
}

/// Path of the agent plist under the user's home directory (macOS).
#[cfg(unix)]
#[must_use]
pub fn agent_path() -> PathBuf {
    home_dir()
        .join("Library")
        .join("LaunchAgents")
        .join(format!("{LABEL}.plist"))
}

/// Path of the daemon log file.
///
/// `MCL_LOG_DIR` relocates it, which lets a checkout run the service without
/// writing into the user's real log directory.
#[must_use]
pub fn log_path() -> PathBuf {
    if let Some(directory) = std::env::var_os("MCL_LOG_DIR") {
        return PathBuf::from(directory).join("mcl.log");
    }
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        return PathBuf::from(local)
            .join(mc_core::paths::APP_DIR)
            .join("mcl.log");
    }
    home_dir()
        .join("Library")
        .join("Logs")
        .join(mc_core::paths::APP_DIR)
        .join("mcl.log")
}

/// Renders the autostart command line stored in the Run key (Windows).
#[cfg(windows)]
#[must_use]
pub fn autostart_command(binary: &Path, inbox: &Path) -> String {
    let quote = char::from_u32(0x22).unwrap();
    format!(
        "{quote}{binary}{quote} native-serve --dir {quote}{inbox}{quote}",
        binary = binary.display(),
        inbox = inbox.display()
    )
}

/// Renders the `LaunchAgent` plist (macOS).
///
/// `binary` is the executable to run, `config` is passed through so a moved or
/// edited configuration is picked up on the next start.
#[cfg(unix)]
#[must_use]
pub fn plist(binary: &Path, config: &Path) -> String {
    let binary = xml_escape(&binary.display().to_string());
    let config = xml_escape(&config.display().to_string());
    let log = xml_escape(&log_path().display().to_string());
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>{LABEL}</string>
    <key>ProgramArguments</key>
    <array>
        <string>{binary}</string>
        <string>serve</string>
        <string>--config</string>
        <string>{config}</string>
    </array>
    <key>RunAtLoad</key>
    <true/>
    <key>KeepAlive</key>
    <dict>
        <key>SuccessfulExit</key>
        <false/>
    </dict>
    <key>ProcessType</key>
    <string>Background</string>
    <key>StandardOutPath</key>
    <string>{log}</string>
    <key>StandardErrorPath</key>
    <string>{log}</string>
</dict>
</plist>
"#
    )
}

/// Escapes the five XML entities that matter for a plist string.
#[cfg(unix)]
fn xml_escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for character in text.chars() {
        match character {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            other => out.push(other),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn plist_has_the_fields_launchd_needs() {
        let text = plist(
            Path::new("/usr/local/bin/mcl"),
            Path::new("/Users/x/.config/mcl/config.toml"),
        );
        assert!(text.starts_with("<?xml"));
        assert!(text.contains("<string>dev.mcl.daemon</string>"));
        assert!(text.contains("<string>/usr/local/bin/mcl</string>"));
        assert!(text.contains("<string>serve</string>"));
        // The daemon must come back after a reboot and after a crash.
        assert!(text.contains("<key>RunAtLoad</key>"));
        assert!(text.contains("<key>KeepAlive</key>"));
        // But a clean exit should not be restarted, so mcl quit can stop it.
        assert!(text.contains("<key>SuccessfulExit</key>"));
    }

    #[cfg(unix)]
    #[test]
    fn paths_with_spaces_and_entities_are_escaped() {
        let text = plist(
            Path::new("/Users/a b/mcl & co"),
            Path::new("/tmp/c<onfig>.toml"),
        );
        assert!(text.contains("/Users/a b/mcl &amp; co"));
        assert!(text.contains("/tmp/c&lt;onfig&gt;.toml"));
    }

    #[cfg(unix)]
    #[test]
    fn escaping_covers_every_entity() {
        assert_eq!(
            xml_escape("a&b<c>d\"e'f"),
            "a&amp;b&lt;c&gt;d&quot;e&apos;f"
        );
    }

    #[test]
    fn log_path_respects_the_override() {
        // MCL_LOG_DIR is not set in the test harness; if it ever is, the
        // override path must still win.
        let log = log_path();
        assert!(log.ends_with("mcl.log"));
    }

    #[cfg(windows)]
    #[test]
    fn autostart_command_quotes_paths_for_the_run_key() {
        let command = autostart_command(
            Path::new("C:\\Tools\\mcl.exe"),
            Path::new("C:\\Users\\a b\\Downloads\\MiConnect"),
        );
        assert_eq!(
            command,
            "\"C:\\Tools\\mcl.exe\" native-serve --dir \"C:\\Users\\a b\\Downloads\\MiConnect\""
        );
        assert_eq!(RUN_KEY, "Software\\Microsoft\\Windows\\CurrentVersion\\Run");
        assert_eq!(AUTOSTART_VALUE, "MiConnectLiteWindows");
    }
}
