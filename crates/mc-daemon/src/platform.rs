//! Runtime platform identity helpers for the daemon, CLI and FFI hosts.
//!
//! Compile-time protocol values live in [`mc_proto::platform`]. This module
//! resolves the human-readable device name when the caller did not supply one:
//! on Windows that is the real computer name (`COMPUTERNAME`) with a neutral
//! fallback, while macOS keeps its historical CLI and FFI fallback strings.

use mc_proto::platform::FALLBACK_DEVICE_NAME;

/// Fallback name the CLI used before platform-aware naming (macOS only).
#[cfg(not(windows))]
const CLI_FALLBACK_NAME: &str = "MacBook (mcl)";
/// Fallback name the FFI host used before platform-aware naming (macOS only).
#[cfg(not(windows))]
const FFI_FALLBACK_NAME: &str = "MacBook (MiConnectLite)";
/// On Windows the neutral fallback replaces the historical macOS strings.
#[cfg(windows)]
const CLI_FALLBACK_NAME: &str = FALLBACK_DEVICE_NAME;
/// On Windows the neutral fallback replaces the historical macOS strings.
#[cfg(windows)]
const FFI_FALLBACK_NAME: &str = FALLBACK_DEVICE_NAME;

/// Local Windows computer name from `COMPUTERNAME`, trimmed and non-empty.
///
/// Returns `None` on non-Windows targets and when the variable is unset or
/// blank. `COMPUTERNAME` is set by Windows for every interactive and service
/// session, so no `unsafe` Win32 call or extra dependency is needed.
#[must_use]
pub fn host_name() -> Option<String> {
    if cfg!(windows) {
        std::env::var("COMPUTERNAME")
            .ok()
            .map(|name| name.trim().to_owned())
            .filter(|name| !name.is_empty())
    } else {
        None
    }
}

/// Picks the platform default name: the Windows computer name when available,
/// otherwise `fallback` on macOS and the neutral fallback on Windows.
fn platform_or_fallback(fallback: &str) -> String {
    if cfg!(windows) {
        host_name().unwrap_or_else(|| FALLBACK_DEVICE_NAME.to_owned())
    } else {
        fallback.to_owned()
    }
}

/// Default `--name` for `mcl native-serve` / `native-send` / `native-clipboard` /
/// `native-mirror` when the flag is omitted.
///
/// Windows uses the real computer name, falling back to
/// [`FALLBACK_DEVICE_NAME`]; macOS keeps its historical `MacBook (mcl)` fallback.
#[must_use]
pub fn cli_default_device_name() -> String {
    platform_or_fallback(CLI_FALLBACK_NAME)
}

/// Default `device_name` for FFI config/send JSON payloads when the field is
/// omitted.
///
/// Windows uses the real computer name, falling back to
/// [`FALLBACK_DEVICE_NAME`]; macOS keeps its historical
/// `MacBook (MiConnectLite)` fallback.
#[must_use]
pub fn ffi_default_device_name() -> String {
    platform_or_fallback(FFI_FALLBACK_NAME)
}

/// Resolves an explicitly passed device name, falling back on Windows when the
/// name is missing or blank.
///
/// A non-blank name is always used verbatim so a name configured in the shell
/// (or passed as a command-line flag) reaches peers unchanged. macOS keeps its
/// previous behaviour and never substitutes a different name.
#[must_use]
pub fn effective_device_name(requested: &str) -> String {
    if cfg!(windows) && requested.trim().is_empty() {
        return host_name().unwrap_or_else(|| FALLBACK_DEVICE_NAME.to_owned());
    }
    requested.to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_names_are_kept_verbatim() {
        assert_eq!(
            effective_device_name("MiConnectLite-Windows"),
            "MiConnectLite-Windows"
        );
        assert_eq!(effective_device_name("  我的电脑  "), "  我的电脑  ");
    }

    #[test]
    fn missing_names_resolve_to_a_non_mac_identity_on_windows() {
        let cli = cli_default_device_name();
        let ffi = ffi_default_device_name();
        if cfg!(windows) {
            let expected = host_name().unwrap_or_else(|| FALLBACK_DEVICE_NAME.to_owned());
            assert_ne!(expected, "");
            assert_eq!(cli, expected);
            assert_eq!(ffi, expected);
            assert_eq!(effective_device_name(""), expected);
            assert_eq!(effective_device_name("   "), expected);
            // The historical macOS fallbacks must never be the Windows default.
            assert_ne!(cli, "MacBook (mcl)");
            assert_ne!(ffi, "MacBook (MiConnectLite)");
            if host_name().is_none() {
                assert_eq!(cli, FALLBACK_DEVICE_NAME);
                assert!(!cli.contains("MacBook"));
            }
        } else {
            assert_eq!(cli, "MacBook (mcl)");
            assert_eq!(ffi, "MacBook (MiConnectLite)");
            assert_eq!(effective_device_name(""), "");
        }
    }
}
