//! Persisted user preferences for the desktop shell.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// User preferences stored as JSON under the roaming app-data directory.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Name advertised over mDNS and shown in Xiaomi Share.
    pub device_name: String,
    /// Whether the cross-device clipboard channel is served.
    pub clipboard: bool,
    /// Whether the receiver starts with the shell.
    pub autostart_service: bool,
    /// Whether Windows launches the shell at login (mirrors the HKCU Run
    /// value; the registry is the truth, this is what the toggle shows).
    pub launch_at_login: bool,
    /// Directory received files are published to; `None` uses the default
    /// `%USERPROFILE%\Downloads\MiConnect`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inbox_dir: Option<String>,
    /// UDP port the receiver binds.
    ///
    /// Fixed rather than ephemeral: the phone remembers the port it discovered
    /// and keeps dialling it, so a restart that moved to a new port broke
    /// sharing until the phone forgot the device. 0 means "pick one".
    #[serde(default = "default_listen_port")]
    pub listen_port: u16,
    /// Whether lock-screen phone notifications are forwarded to Windows toasts
    /// (`notifi_trans`, same-account phones only). Off by default: the phone
    /// must approve the subscription on first use.
    pub notification_sync: bool,
    /// Whether dragging files from Explorer pops the floating quick-send shelf.
    #[serde(default = "default_true")]
    pub drop_shelf_enabled: bool,
    /// Preferred phone short DID pinned by the user, sorted first and used by
    /// the quick-send shelf and clipboard auto-connect.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pinned_did: Option<String>,
    /// Whether the Xiaomi account certificate bundle is used (turning this off
    /// switches back to anonymous `00 40 0e` discovery).
    #[serde(default = "default_true")]
    pub use_account: bool,
    /// Preferred standalone app display scale (`native` / `tablet` / `compact` / `high_res`).
    #[serde(default = "default_app_display_scale")]
    pub app_display_scale: String,
    /// Default local audio playback volume for mirror windows (`0.0` muted .. `1.0`).
    #[serde(default)]
    pub mirror_default_volume: f32,
    /// Phone wheel-scroll units produced by one standard Windows wheel detent
    /// in mirror windows. Larger values scroll faster; shown as「行/格」in
    /// Settings. Kept clamped through [`Self::effective_mirror_wheel_lines`].
    #[serde(default = "default_mirror_wheel_lines")]
    pub mirror_wheel_lines: u32,
    /// Whether Windows Hello biometric unlock is advertised to the phone.
    #[serde(default = "default_true")]
    pub windows_hello_unlock: bool,
    /// Unix timestamp (seconds) of the last automatic GitHub release check.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_update_check_unix: Option<u64>,
}

const fn default_true() -> bool {
    true
}

const fn default_mirror_wheel_lines() -> u32 {
    DEFAULT_MIRROR_WHEEL_LINES
}

/// Default (and minimum) scroll amount per mouse-wheel detent in mirror windows.
pub const DEFAULT_MIRROR_WHEEL_LINES: u32 = 30;
/// Largest scroll amount offered by the Settings presets.
pub const MAX_MIRROR_WHEEL_LINES: u32 = 180;
/// Preset scroll amounts offered in Settings, from slowest to fastest.
pub const MIRROR_WHEEL_LINE_PRESETS: [u32; 6] = [30, 45, 60, 90, 120, 180];

fn default_app_display_scale() -> String {
    mc_core::mirror::AppDisplayScale::default()
        .as_str()
        .to_owned()
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            device_name: "MiConnectLite-Windows".to_owned(),
            clipboard: true,
            autostart_service: true,
            launch_at_login: false,
            inbox_dir: None,
            listen_port: default_listen_port(),
            notification_sync: false,
            drop_shelf_enabled: true,
            pinned_did: None,
            use_account: true,
            app_display_scale: default_app_display_scale(),
            mirror_default_volume: 0.0,
            mirror_wheel_lines: DEFAULT_MIRROR_WHEEL_LINES,
            windows_hello_unlock: true,
            last_update_check_unix: None,
        }
    }
}

impl Settings {
    /// Path of the settings file under the roaming app-data directory.
    #[must_use]
    pub fn path() -> PathBuf {
        let base = std::env::var_os("APPDATA").map_or_else(|| PathBuf::from("."), PathBuf::from);
        base.join("MiConnectLite").join("settings.json")
    }

    /// Loads the settings, falling back to defaults on any error.
    #[must_use]
    pub fn load() -> Self {
        std::fs::read_to_string(Self::path())
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default()
    }

    /// Writes the settings back to disk, ignoring failures.
    pub fn save(&self) {
        let path = Self::path();
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(text) = serde_json::to_string_pretty(self) {
            let _ = std::fs::write(path, text);
        }
    }

    /// Default directory received files are published to.
    #[must_use]
    pub fn default_inbox_dir() -> PathBuf {
        std::env::var_os("USERPROFILE")
            .map_or_else(std::env::temp_dir, PathBuf::from)
            .join("Downloads")
            .join("MiConnect")
    }

    /// Effective inbox: the user's choice when set, otherwise the default.
    #[must_use]
    pub fn inbox_dir(&self) -> PathBuf {
        self.inbox_dir
            .as_ref()
            .map_or_else(Self::default_inbox_dir, PathBuf::from)
    }

    /// Mirror wheel scroll amount clamped to the range Settings offers.
    #[must_use]
    pub fn effective_mirror_wheel_lines(&self) -> u32 {
        self.mirror_wheel_lines
            .clamp(DEFAULT_MIRROR_WHEEL_LINES, MAX_MIRROR_WHEEL_LINES)
    }
}

/// Port the receiver binds unless the user overrides it.
///
/// Matches the range Xiaomi's own client uses so the value looks plausible to
/// the peer; the exact number does not matter as long as it is stable.
#[must_use]
pub const fn default_listen_port() -> u16 {
    60562
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mirror_wheel_defaults_to_thirty_and_clamps_hand_edited_values() {
        let mut settings = Settings::default();
        assert_eq!(settings.mirror_wheel_lines, 30);
        assert_eq!(settings.effective_mirror_wheel_lines(), 30);

        settings.mirror_wheel_lines = 0;
        assert_eq!(settings.effective_mirror_wheel_lines(), 30);
        settings.mirror_wheel_lines = 999;
        assert_eq!(settings.effective_mirror_wheel_lines(), 180);
    }

    #[test]
    fn old_settings_without_the_wheel_field_still_get_the_new_default() {
        let settings: Settings = serde_json::from_str("{}").expect("defaults fill every field");
        assert_eq!(settings.mirror_wheel_lines, DEFAULT_MIRROR_WHEEL_LINES);
    }
}
