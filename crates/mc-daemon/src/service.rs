//! Installing the daemon as a launchd agent.
//!
//! A background receiver is only useful if it comes back after a reboot, so the
//! daemon can write its own `LaunchAgent` and ask launchd to load it. The plist is
//! generated from a template rather than shipped as a file, so the paths always
//! match wherever the binary actually lives.

use std::path::{Path, PathBuf};

/// Launchd label, also the plist file name.
pub const LABEL: &str = "dev.mcl.daemon";

/// Path of the agent plist under the user's home directory.
#[must_use]
pub fn agent_path() -> PathBuf {
    let home = std::env::var_os("HOME").map_or_else(|| PathBuf::from("."), PathBuf::from);
    home.join("Library")
        .join("LaunchAgents")
        .join(format!("{LABEL}.plist"))
}

/// Path of the daemon log file.
///
/// `MCL_LOG_DIR` relocates it, which lets a checkout run the service without
/// writing into the user's real `~/Library/Logs/mcl`.
#[must_use]
pub fn log_path() -> PathBuf {
    if let Some(directory) = std::env::var_os("MCL_LOG_DIR") {
        return PathBuf::from(directory).join("mcl.log");
    }
    let home = std::env::var_os("HOME").map_or_else(|| PathBuf::from("."), PathBuf::from);
    home.join("Library")
        .join("Logs")
        .join("mcl")
        .join("mcl.log")
}

/// Renders the `LaunchAgent` plist.
///
/// `binary` is the executable to run, `config` is passed through so a moved or
/// edited configuration is picked up on the next start.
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
        // But a clean exit should not be restarted, so `mcl quit` can stop it.
        assert!(text.contains("<key>SuccessfulExit</key>"));
    }

    #[test]
    fn paths_with_spaces_and_entities_are_escaped() {
        let text = plist(
            Path::new("/Users/a b/mcl & co"),
            Path::new("/tmp/c<onfig>.toml"),
        );
        assert!(text.contains("/Users/a b/mcl &amp; co"));
        assert!(text.contains("/tmp/c&lt;onfig&gt;.toml"));
    }

    #[test]
    fn escaping_covers_every_entity() {
        assert_eq!(
            xml_escape("a&b<c>d\"e'f"),
            "a&amp;b&lt;c&gt;d&quot;e&apos;f"
        );
    }

    #[test]
    fn agent_and_log_paths_are_under_home() {
        if let Some(home) = std::env::var_os("HOME") {
            let home = PathBuf::from(home);
            assert!(agent_path().starts_with(&home));
            assert!(agent_path().ends_with(format!("{LABEL}.plist")));
            assert!(log_path().starts_with(&home));
        }
    }
}
