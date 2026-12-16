//! Platform identity defaults reported to peers.
//!
//! The phone uses these values to label the computer and pick an icon, so they
//! describe the platform this build actually runs on rather than the macOS host
//! the protocol was first captured from. Every value is fixed at compile time
//! from `cfg`, keeping this crate free of I/O.
//!
//! Runtime defaults that need the machine name (for example the CLI's `--name`
//! fallback) live in `mc-daemon::platform`.

/// Neutral fallback name used when no caller-supplied device name is available.
pub const FALLBACK_DEVICE_NAME: &str = "MiConnectLite";

/// `lyraDeviceType` reported to peers in mDNS adverts, Hello, and `00150323`
/// same-account `SyncFrame` / `ReplySyncFrame` device info.
///
/// The phone maps this value to its own built-in icon: macOS keeps `14`
/// (`isMacBook()` → `ic_device_mac`), while Windows reports `21` (`isOtherPc()`
/// → `ic_windows_pc`). This is only the over-the-wire identity; the cloud
/// certificate `device_type` stays `14` and is not derived from this value.
#[must_use]
pub const fn lyra_device_type() -> u8 {
    if cfg!(windows) {
        crate::discovery::TYPE_OTHER_PC
    } else {
        crate::discovery::TYPE_COMPUTER
    }
}

/// Hardware family reported in the Hello device block (field 15).
#[must_use]
pub const fn hardware_family() -> &'static str {
    if cfg!(target_os = "macos") {
        "Mac"
    } else if cfg!(windows) {
        "Windows"
    } else if cfg!(target_os = "linux") {
        "Linux"
    } else {
        "Unknown"
    }
}

/// SDK version tag reported in the Hello device block (field 11).
#[must_use]
pub const fn sdk_version() -> &'static str {
    if cfg!(target_os = "macos") {
        "macos"
    } else if cfg!(windows) {
        "windows"
    } else if cfg!(target_os = "linux") {
        "linux"
    } else {
        "unknown"
    }
}

/// Operating system name reported in same-account device info and DM binds.
#[must_use]
pub const fn os_name() -> &'static str {
    if cfg!(target_os = "macos") {
        "macOS"
    } else if cfg!(windows) {
        "Windows"
    } else if cfg!(target_os = "linux") {
        "Linux"
    } else {
        "Unknown"
    }
}

/// Device model / hardware product name reported to peers.
///
/// macOS keeps the captured `MacBook` value; Windows and Linux report a neutral
/// PC model so the same-account device list never labels a Windows host as a Mac.
#[must_use]
pub const fn model_name() -> &'static str {
    if cfg!(target_os = "macos") {
        "MacBook"
    } else if cfg!(windows) {
        "Windows PC"
    } else if cfg!(target_os = "linux") {
        "Linux PC"
    } else {
        "PC"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identity_strings_match_the_build_target() {
        if cfg!(windows) {
            assert_eq!(hardware_family(), "Windows");
            assert_eq!(sdk_version(), "windows");
            assert_eq!(os_name(), "Windows");
            assert_eq!(model_name(), "Windows PC");
            for value in [hardware_family(), sdk_version(), os_name(), model_name()] {
                assert!(!value.contains("MacBook"));
                assert!(!value.contains("macOS"));
            }
        } else if cfg!(target_os = "macos") {
            assert_eq!(hardware_family(), "Mac");
            assert_eq!(sdk_version(), "macos");
            assert_eq!(os_name(), "macOS");
            assert_eq!(model_name(), "MacBook");
        } else if cfg!(target_os = "linux") {
            assert_eq!(hardware_family(), "Linux");
            assert_eq!(sdk_version(), "linux");
            assert_eq!(os_name(), "Linux");
            assert_eq!(model_name(), "Linux PC");
        }
        assert_eq!(FALLBACK_DEVICE_NAME, "MiConnectLite");
    }

    #[test]
    fn lyra_device_type_selects_the_platform_icon() {
        if cfg!(windows) {
            assert_eq!(lyra_device_type(), 21);
            assert_eq!(
                lyra_device_type(),
                crate::discovery::TYPE_OTHER_PC,
                "Windows must report OtherPc"
            );
        } else {
            assert_eq!(lyra_device_type(), 14);
            assert_eq!(
                lyra_device_type(),
                crate::discovery::TYPE_COMPUTER,
                "macOS and other hosts keep the captured computer type"
            );
        }
    }
}
