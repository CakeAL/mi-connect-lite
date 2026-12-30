//! Thin Windows wrapper around [`mc_core::update`].
//!
//! All release parsing, asset matching, HTTPS streaming downloads,
//! `SHA256SUMS.txt` verification, PE validation, and `self-replace` execution
//! live in [`mc_core::update`].

pub use mc_core::update::{
    DEFAULT_AUTO_CHECK_INTERVAL_SECS, UpdateTaskSnapshot, apply_staged_update, cancel_download,
    poll_state, start_check, start_download,
};

/// Formats a byte count into a compact human-readable string (`B`, `KB`, `MB`).
#[must_use]
#[allow(clippy::cast_precision_loss)]
pub fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    let value = bytes as f64;
    if value >= MB {
        format!("{:.1} MB", value / MB)
    } else if value >= KB {
        format!("{:.0} KB", value / KB)
    } else {
        format!("{bytes} B")
    }
}

#[cfg(test)]
mod tests {
    use super::format_bytes;
    use mc_core::update::{ReleaseInfo, is_newer, parse_release_json};

    #[test]
    fn compares_dotted_versions_and_ignores_v_prefix() {
        assert!(is_newer("v0.3.0", "0.2.0"));
        assert!(is_newer("0.10.0", "0.9.9"));
        assert!(!is_newer("0.2.0", "0.2.0"));
        assert!(!is_newer("0.2.0", "0.2.1"));
        assert!(!is_newer("v0.2.0-rc.1", "0.2.0"));
    }

    #[test]
    fn parses_release_json_and_rejects_unsafe_links() {
        let release = parse_release_json(
            r#"{"tag_name":"v0.3.0","html_url":"https://github.com/CakeAL/mi-connect-lite/releases/tag/v0.3.0"}"#,
        )
        .expect("release");
        assert_eq!(
            release,
            ReleaseInfo {
                tag: "v0.3.0".to_owned(),
                name: None,
                html_url: "https://github.com/CakeAL/mi-connect-lite/releases/tag/v0.3.0"
                    .to_owned(),
                notes: None,
                asset: None,
                checksums_url: None,
            }
        );
        let fallback =
            parse_release_json(r#"{"tag_name":"v0.3.0","html_url":"javascript:alert(1)"}"#)
                .expect("release with fallback url");
        assert!(fallback.html_url.starts_with("https://github.com/"));
        assert!(parse_release_json(r#"{"html_url":"https://github.com/x"}"#).is_err());
    }

    #[test]
    fn formats_download_sizes() {
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(2048), "2 KB");
        assert_eq!(format_bytes(15 * 1024 * 1024), "15.0 MB");
    }
}
