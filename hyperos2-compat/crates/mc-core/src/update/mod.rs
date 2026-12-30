//! Shared GitHub release update checking, downloading, verification, and
//! self-replacement engine.
//!
//! Both the macOS `SwiftUI` client (via `mc-ffi`) and the Windows GPUI shell
//! share this module as the single source of truth for:
//! - GitHub Releases API queries, semantic version comparison, and platform
//!   asset matching;
//! - Streaming HTTPS downloads with progress reporting, cancellation, and
//!   strict `SHA256SUMS.txt` verification;
//! - Platform-specific extraction, validation, atomic self-replacement
//!   (`self-replace` on Windows; `ditto` + `codesign` + detached atomic swap
//!   on macOS), and relaunch handoff.

mod engine;
mod install;

use std::cmp::Ordering;

use serde::{Deserialize, Serialize};

pub use engine::{
    apply_staged_update, cancel_download, check_latest_release, cleanup_stale_updates, poll_state,
    start_check, start_download,
};
pub use install::{extract_windows_exe_from_zip, probe_dir_writable};

/// GitHub Releases API endpoint for the latest published release.
pub const LATEST_RELEASE_API_URL: &str =
    "https://api.github.com/repos/CakeAL/mi-connect-lite/releases/latest";

/// Fallback GitHub Releases web page when a release payload lacks a safe URL.
pub const RELEASES_URL: &str = "https://github.com/CakeAL/mi-connect-lite/releases";

/// Trusted download URL prefix for official release artifacts.
pub const RELEASE_DOWNLOAD_PREFIX: &str =
    "https://github.com/CakeAL/mi-connect-lite/releases/download/";

/// Exact filename published for this Windows x64 edition.
const WINDOWS_ASSET: &str = "MiConnectLite-hyperOS2_Windows.exe";

/// Default automatic update check interval (24 hours).
pub const DEFAULT_AUTO_CHECK_INTERVAL_SECS: u64 = 24 * 60 * 60;

/// Single release asset matching the running platform and CPU architecture.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseAsset {
    /// Asset filename, e.g. `MiConnectLite-0.3.1-macos-arm64.zip`.
    pub name: String,
    /// Validated `https://github.com/CakeAL/mi-connect-lite/releases/download/...` URL.
    pub download_url: String,
    /// Expected size in bytes reported by GitHub (`0` if omitted).
    #[serde(default)]
    pub size: u64,
}

/// Parsed subset of a GitHub release payload needed by desktop clients.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseInfo {
    /// Release tag, e.g. `v0.3.0`.
    pub tag: String,
    /// Optional human-readable release title.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Validated `https://github.com/...` URL for the release page.
    pub html_url: String,
    /// Optional truncated release notes excerpt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
    /// Platform-matched downloadable asset, if published in this release.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asset: Option<ReleaseAsset>,
    /// Validated download URL for `SHA256SUMS.txt`, if published in this release.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checksums_url: Option<String>,
}

impl ReleaseInfo {
    /// Returns `true` when this release carries both a platform archive and a
    /// matching `SHA256SUMS.txt` file for in-app verified installation.
    #[must_use]
    pub fn can_self_update(&self) -> bool {
        let (Some(asset), Some(checksums)) = (&self.asset, &self.checksums_url) else {
            return false;
        };
        is_release_file(&self.tag, &asset.name, &asset.download_url)
            && is_release_file(&self.tag, "SHA256SUMS.txt", checksums)
    }

    // Downloads may be initiated with a caller-supplied ReleaseInfo via FFI.
    // Recheck the running target, even for previously parsed metadata.
    fn matches_target(&self, os: &str, arch: &str) -> bool {
        self.can_self_update()
            && self.asset.as_ref().is_some_and(|asset| {
                expected_asset_name(&self.tag, os, arch).as_deref() == Some(asset.name.as_str())
            })
    }
}

fn is_release_file(tag: &str, name: &str, url: &str) -> bool {
    is_safe_release_download_url(url)
        && valid_release_tag(tag)
        && url == format!("{RELEASE_DOWNLOAD_PREFIX}{tag}/{name}")
}

fn valid_release_tag(tag: &str) -> bool {
    normalize_version(tag)
        .as_bytes()
        .first()
        .is_some_and(u8::is_ascii_digit)
        && tag
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-' | b'_' | b'+'))
}

/// Outcome of evaluating a GitHub `/releases/latest` HTTP response against the
/// running application version.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum UpdateEvaluation {
    /// The running version is already up to date (or no release exists yet).
    UpToDate {
        /// Latest release tag when one was returned (`None` on HTTP 404).
        latest_tag: Option<String>,
    },
    /// A newer GitHub release is available.
    UpdateAvailable {
        /// Normalized release tag (e.g. `v0.3.0`).
        latest_version: String,
        /// Validated browser URL for the release page.
        release_url: String,
        /// Optional release title.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        /// Full parsed release metadata (including matched asset & checksums).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        release: Option<Box<ReleaseInfo>>,
    },
    /// The check failed with a human-readable diagnostic message.
    Failed {
        /// Localized error message for display.
        message: String,
    },
}

/// Real-time state snapshot of the shared background self-updater.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(tag = "phase", rename_all = "snake_case")]
pub enum UpdateTaskSnapshot {
    /// No check or update has been started yet.
    #[default]
    Idle,
    /// Querying GitHub's latest release API.
    Checking,
    /// Running version is already current.
    UpToDate {
        /// Latest release tag returned by GitHub (`None` on HTTP 404).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        latest_tag: Option<String>,
    },
    /// A newer release is available to download or open in a browser.
    Available {
        /// Full metadata for the newer release.
        release: ReleaseInfo,
    },
    /// Streaming the release archive over HTTPS.
    Downloading {
        /// Target release version tag.
        version: String,
        /// Bytes downloaded so far.
        downloaded_bytes: u64,
        /// Expected total bytes (`0` if unknown).
        total_bytes: u64,
        /// Whether the UI should immediately install and restart once staged.
        auto_apply: bool,
    },
    /// Verifying the downloaded archive against `SHA256SUMS.txt`.
    Verifying {
        /// Target release version tag.
        version: String,
        /// Whether the UI should immediately install and restart once staged.
        auto_apply: bool,
    },
    /// Extracting and validating the platform payload (`.exe` or `.app`).
    Extracting {
        /// Target release version tag.
        version: String,
        /// Whether the UI should immediately install and restart once staged.
        auto_apply: bool,
    },
    /// Package is verified, extracted, and ready to replace the running app.
    ReadyToInstall {
        /// Target release version tag.
        version: String,
        /// Browser release page URL as fallback reference.
        release_url: String,
        /// Absolute path to the validated staged payload.
        staged_path: String,
        /// True when triggered by an explicit "Download & Update" click so the
        /// host should apply and restart automatically without a second click.
        auto_apply: bool,
    },
    /// Replacing the current binary/bundle and scheduling relaunch.
    Applying {
        /// Target release version tag.
        version: String,
    },
    /// Replacement succeeded or was scheduled; the host app must exit now.
    Restarting {
        /// Target release version tag.
        version: String,
    },
    /// Any stage failed with a user-facing diagnostic message.
    Failed {
        /// Localized failure description.
        message: String,
        /// Optional release page URL so the user can fall back to manual download.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        release_url: Option<String>,
        /// Optional target version associated with the failure.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        version: Option<String>,
    },
}

/// Result returned by [`apply_staged_update`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApplyOutcome {
    /// Whether the caller must now gracefully stop services and terminate the
    /// current process so the replacement/relaunch completes cleanly.
    pub should_exit: bool,
    /// Target version that was applied.
    pub version: String,
}

/// Compares two dotted numeric version strings (ignoring a leading `v`/`V` and
/// pre-release/build suffixes such as `-rc.1` or `+meta`). Missing trailing
/// components count as zero.
#[must_use]
pub fn compare_versions(lhs: &str, rhs: &str) -> Ordering {
    fn parse_parts(version: &str) -> [u64; 4] {
        let mut out = [0_u64; 4];
        let trimmed = version.trim().trim_start_matches(['v', 'V']);
        let core = trimmed.split(['-', '+']).next().unwrap_or(trimmed);
        for (slot, piece) in out.iter_mut().zip(core.split('.')) {
            let numeric: String = piece.chars().take_while(char::is_ascii_digit).collect();
            *slot = numeric.parse().unwrap_or(0);
        }
        out
    }

    parse_parts(lhs).cmp(&parse_parts(rhs))
}

/// Returns `true` when `latest` is strictly newer than `current`.
#[must_use]
pub fn is_newer(latest: &str, current: &str) -> bool {
    compare_versions(latest, current) == Ordering::Greater
}

/// Strips a leading `v` or `V` and surrounding whitespace from a release tag.
#[must_use]
pub fn normalize_version(version: &str) -> &str {
    version.trim().trim_start_matches(['v', 'V'])
}

/// Maps a non-200 HTTP status from GitHub's releases API to a clear error text.
#[must_use]
pub fn http_status_error(status: u16) -> String {
    match status {
        404 => "未找到 Release（仓库未公开或尚未发布）".to_owned(),
        403 | 429 => "GitHub API 访问受限，请稍后再试或直接访问 GitHub".to_owned(),
        other => format!("更新服务返回 HTTP {other}"),
    }
}

/// Returns `true` when `url` points directly to an official release download
/// asset in this repository.
#[must_use]
pub fn is_safe_release_download_url(url: &str) -> bool {
    url.starts_with(RELEASE_DOWNLOAD_PREFIX) && !url.chars().any(char::is_control)
}

/// Computes the expected asset for a target. Windows only accepts the dedicated
/// x64 `HyperOS 2` executable. Standard Windows ZIPs belong to another edition.
#[must_use]
pub fn expected_asset_name(tag: &str, os: &str, arch: &str) -> Option<String> {
    if !valid_release_tag(tag) {
        return None;
    }
    let ver = normalize_version(tag);
    match (os, arch) {
        ("macos", "aarch64" | "arm64") => Some(format!("MiConnectLite-{ver}-macos-arm64.zip")),
        ("macos", "x86_64") => Some(format!("MiConnectLite-{ver}-macos-x86_64.zip")),
        ("windows", "x86_64") => Some(WINDOWS_ASSET.to_owned()),
        _ => None,
    }
}

/// Parses a `SHA256SUMS.txt` document and returns the expected lowercase
/// 64-character hex SHA-256 digest for `asset_name`.
pub fn parse_sha256_sums(content: &str, asset_name: &str) -> Result<String, String> {
    for raw_line in content.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut parts = line.split_whitespace();
        let Some(hash) = parts.next() else {
            continue;
        };
        let Some(name_part) = parts.next() else {
            continue;
        };
        let normalized_name = name_part.trim_start_matches('*');
        if normalized_name == asset_name {
            let lower = hash.to_ascii_lowercase();
            if lower.len() == 64 && lower.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Ok(lower);
            }
            return Err(format!("SHA256SUMS.txt 中 {asset_name} 的校验值格式无效"));
        }
    }
    Err(format!("SHA256SUMS.txt 中未找到 {asset_name} 的校验值"))
}

/// Parses a GitHub `/releases/latest` JSON payload using the current host's OS
/// and CPU architecture for asset selection.
pub fn parse_release_json(body: &str) -> Result<ReleaseInfo, String> {
    parse_release_json_for_target(body, std::env::consts::OS, std::env::consts::ARCH)
}

/// Parses a GitHub `/releases/latest` JSON payload for an explicit `(os, arch)`
/// target, rejecting unsafe URLs.
pub fn parse_release_json_for_target(
    body: &str,
    os: &str,
    arch: &str,
) -> Result<ReleaseInfo, String> {
    let json: serde_json::Value =
        serde_json::from_str(body).map_err(|error| format!("响应解析失败：{error}"))?;
    let tag = json
        .get("tag_name")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|tag| !tag.is_empty())
        .ok_or_else(|| "更新响应缺少版本号".to_owned())?
        .to_owned();
    let name = json
        .get("name")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|title| !title.is_empty())
        .map(str::to_owned);
    let html_url = json
        .get("html_url")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|url| *url == format!("{RELEASES_URL}/tag/{tag}") && valid_release_tag(&tag))
        .unwrap_or(RELEASES_URL)
        .to_owned();
    let notes = json
        .get("body")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(truncate_notes);

    let expected_name = expected_asset_name(&tag, os, arch);
    let mut matched_asset = None;
    let mut checksums_url = None;

    if let Some(assets) = json.get("assets").and_then(serde_json::Value::as_array) {
        for item in assets {
            let Some(asset_name) = item.get("name").and_then(serde_json::Value::as_str) else {
                continue;
            };
            let Some(download_url) = item
                .get("browser_download_url")
                .and_then(serde_json::Value::as_str)
                .map(str::trim)
                .filter(|url| is_release_file(&tag, asset_name, url))
            else {
                continue;
            };
            if asset_name == "SHA256SUMS.txt" {
                checksums_url = Some(download_url.to_owned());
            } else if expected_name.as_deref() == Some(asset_name) {
                let size = item
                    .get("size")
                    .and_then(serde_json::Value::as_u64)
                    .unwrap_or(0);
                matched_asset = Some(ReleaseAsset {
                    name: asset_name.to_owned(),
                    download_url: download_url.to_owned(),
                    size,
                });
            }
        }
    }

    Ok(ReleaseInfo {
        tag,
        name,
        html_url,
        notes,
        asset: matched_asset,
        checksums_url,
    })
}

fn truncate_notes(raw: &str) -> String {
    const MAX_CHARS: usize = 600;
    let mut out: String = raw.chars().take(MAX_CHARS).collect();
    if raw.chars().count() > MAX_CHARS {
        out.push('…');
    }
    out
}

/// Evaluates an HTTP response from GitHub's latest-release endpoint against
/// `current_version`.
#[must_use]
pub fn evaluate_release_response(
    status: u16,
    body: &str,
    current_version: &str,
) -> UpdateEvaluation {
    if status == 404 {
        return UpdateEvaluation::UpToDate { latest_tag: None };
    }
    if status != 200 {
        return UpdateEvaluation::Failed {
            message: http_status_error(status),
        };
    }
    match parse_release_json(body) {
        Ok(release) => {
            if is_newer(&release.tag, current_version) {
                UpdateEvaluation::UpdateAvailable {
                    latest_version: release.tag.clone(),
                    release_url: release.html_url.clone(),
                    title: release.name.clone(),
                    release: Some(Box::new(release)),
                }
            } else {
                UpdateEvaluation::UpToDate {
                    latest_tag: Some(release.tag),
                }
            }
        }
        Err(message) => UpdateEvaluation::Failed { message },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_dotted_versions_and_ignores_prefixes_and_prerelease() {
        assert_eq!(compare_versions("0.1.0", "v0.1.0"), Ordering::Equal);
        assert!(is_newer("v0.3.0", "0.2.0"));
        assert!(is_newer("0.10.0", "0.9.9"));
        assert!(is_newer("v0.1.1-beta.1", "0.1.0"));
        assert!(!is_newer("0.2.0", "0.2.0"));
        assert!(!is_newer("0.2.0", "0.2.1"));
        assert!(!is_newer("v0.2.0-rc.1", "0.2.0"));
    }

    #[test]
    fn matches_platform_release_assets_and_rejects_untrusted_urls() {
        let payload = r#"{
            "tag_name": "v0.3.1",
            "name": "MiConnectLite v0.3.1",
            "html_url": "https://github.com/CakeAL/mi-connect-lite/releases/tag/v0.3.1",
            "body": "Bug fixes and updater.",
            "assets": [
                {
                    "name": "MiConnectLite-0.3.1-macos-arm64.zip",
                    "size": 12345678,
                    "browser_download_url": "https://github.com/CakeAL/mi-connect-lite/releases/download/v0.3.1/MiConnectLite-0.3.1-macos-arm64.zip"
                },
                {
                    "name": "MiConnectLite-0.3.1-windows-x86_64.zip",
                    "size": 23456789,
                    "browser_download_url": "https://github.com/CakeAL/mi-connect-lite/releases/download/v0.3.1/MiConnectLite-0.3.1-windows-x86_64.zip"
                },
                {
                    "name": "MiConnectLite-0.3.1-windows-arm64.zip",
                    "size": 23456789,
                    "browser_download_url": "https://evil.example.com/MiConnectLite-0.3.1-windows-arm64.zip"
                },
                {
                    "name": "SHA256SUMS.txt",
                    "size": 300,
                    "browser_download_url": "https://github.com/CakeAL/mi-connect-lite/releases/download/v0.3.1/SHA256SUMS.txt"
                }
            ]
        }"#;

        let mac = parse_release_json_for_target(payload, "macos", "aarch64").expect("mac");
        assert!(mac.can_self_update());
        assert_eq!(
            mac.asset.as_ref().map(|a| a.name.as_str()),
            Some("MiConnectLite-0.3.1-macos-arm64.zip")
        );
        assert_eq!(mac.asset.as_ref().map(|a| a.size), Some(12_345_678));

        let win = parse_release_json_for_target(payload, "windows", "x86_64").expect("win");
        assert!(win.asset.is_none());
        assert!(!win.can_self_update());

        let untrusted =
            parse_release_json_for_target(payload, "windows", "aarch64").expect("win arm64");
        assert!(untrusted.asset.is_none());
        assert!(!untrusted.can_self_update());
    }

    #[test]
    fn windows_only_accepts_the_exact_hyperos2_exe_and_checksums_from_the_same_tag() {
        let payload = serde_json::json!({
            "tag_name": "v0.3.2",
            "assets": [
                {
                    "name": WINDOWS_ASSET,
                    "browser_download_url": format!("{RELEASE_DOWNLOAD_PREFIX}v0.3.2/{WINDOWS_ASSET}")
                },
                {
                    "name": "SHA256SUMS.txt",
                    "browser_download_url": format!("{RELEASE_DOWNLOAD_PREFIX}v0.3.2/SHA256SUMS.txt")
                }
            ]
        }).to_string();
        let parse = |body: &str| parse_release_json_for_target(body, "windows", "x86_64").unwrap();
        let mut win = parse(&payload);
        assert!(win.matches_target("windows", "x86_64"));
        assert!(!win.matches_target("windows", "aarch64"));
        assert!(!parse(&payload.replace("hyperOS2", "HyperOS2")).can_self_update());
        assert!(!parse(&payload.replace("v0.3.2/SHA256", "v0.3.1/SHA256")).can_self_update());
        assert!(
            !parse(&payload.replace("download/v0.3.2/", "download/v0.3.2/../")).can_self_update()
        );
        assert!(!parse(&payload.replace("CakeAL", "other")).can_self_update());
        assert!(!parse(&payload.replace("SHA256SUMS.txt", "hashes.txt")).can_self_update());
        let asset = win.asset.as_mut().unwrap();
        "MiConnectLite-0.3.2-windows-x86_64.zip".clone_into(&mut asset.name);
        asset.download_url = format!("{RELEASE_DOWNLOAD_PREFIX}v0.3.2/{}", asset.name);
        assert!(!win.matches_target("windows", "x86_64"));
    }

    #[test]
    fn parses_release_json_and_rejects_unsafe_links() {
        let release = parse_release_json(
            r#"{"tag_name":"v0.3.0","name":"Release 0.3.0","html_url":"https://github.com/CakeAL/mi-connect-lite/releases/tag/v0.3.0"}"#,
        )
        .expect("release");
        assert_eq!(release.tag, "v0.3.0");
        assert_eq!(release.name.as_deref(), Some("Release 0.3.0"));
        assert_eq!(
            release.html_url,
            "https://github.com/CakeAL/mi-connect-lite/releases/tag/v0.3.0"
        );
        let fallback =
            parse_release_json(r#"{"tag_name":"v0.3.0","html_url":"javascript:alert(1)"}"#)
                .expect("release with fallback url");
        assert_eq!(fallback.html_url, RELEASES_URL);
        assert!(parse_release_json(r#"{"html_url":"https://github.com/x"}"#).is_err());
    }

    #[test]
    fn parses_sha256_sums_lines() {
        let hex = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        let sums = format!(
            "{hex}  MiConnectLite-0.3.1-macos-arm64.zip\n\
             ABCDEF0123456789ABCDEF0123456789ABCDEF0123456789ABCDEF0123456789 *MiConnectLite-0.3.1-windows-x86_64.zip\n"
        );
        assert_eq!(
            parse_sha256_sums(&sums, "MiConnectLite-0.3.1-macos-arm64.zip").expect("mac hash"),
            hex
        );
        assert_eq!(
            parse_sha256_sums(&sums, "MiConnectLite-0.3.1-windows-x86_64.zip").expect("win hash"),
            "abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789"
        );
        assert!(parse_sha256_sums(&sums, "missing.zip").is_err());
        assert!(parse_sha256_sums("not-a-hash  bad.zip\n", "bad.zip").is_err());
    }

    #[test]
    fn evaluates_http_responses_consistently() {
        assert_eq!(
            evaluate_release_response(404, "", "0.2.1"),
            UpdateEvaluation::UpToDate { latest_tag: None }
        );
        assert!(matches!(
            evaluate_release_response(429, "", "0.2.1"),
            UpdateEvaluation::Failed { .. }
        ));
        let eval = evaluate_release_response(
            200,
            r#"{"tag_name":"v0.3.0","html_url":"https://github.com/CakeAL/mi-connect-lite/releases/tag/v0.3.0"}"#,
            "0.2.1",
        );
        assert!(matches!(
            eval,
            UpdateEvaluation::UpdateAvailable {
                ref latest_version,
                ref release_url,
                title: None,
                release: Some(_),
            } if latest_version == "v0.3.0"
                && release_url == "https://github.com/CakeAL/mi-connect-lite/releases/tag/v0.3.0"
        ));
    }
}
