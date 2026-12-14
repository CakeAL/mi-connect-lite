//! "Start with Windows" for the shell: the per-user Run key.
//!
//! `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` is what Task
//! Manager's Startup apps page lists, so the switch in Settings is the same
//! one the user can also find in the OS — no service, no scheduled task. The
//! key and value name come from `mc-daemon`, so `mcl install` and this
//! switch claim the same slot.

use windows::Win32::Foundation::WIN32_ERROR;
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_SET_VALUE, REG_SZ, RegCloseKey, RegDeleteKeyValueW,
    RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
};
use windows::core::{HSTRING, PCWSTR};

fn run_key() -> HSTRING {
    HSTRING::from(mc_daemon::RUN_KEY)
}

fn value_name() -> HSTRING {
    HSTRING::from(mc_daemon::AUTOSTART_VALUE)
}

/// Opens the Run key with `access`, closing it again after `body` runs.
fn with_run_key<T>(
    access: windows::Win32::System::Registry::REG_SAM_FLAGS,
    body: impl FnOnce(HKEY) -> T,
) -> Result<T, WIN32_ERROR> {
    unsafe {
        let mut key = HKEY::default();
        let status = RegOpenKeyExW(HKEY_CURRENT_USER, &run_key(), None, access, &mut key);
        if status == WIN32_ERROR(0) {
            let result = body(key);
            let _ = RegCloseKey(key);
            Ok(result)
        } else {
            Err(status)
        }
    }
}

/// Whether the Run value currently exists (i.e. the app starts at login).
#[must_use]
pub fn is_enabled() -> bool {
    with_run_key(KEY_READ, |key| unsafe {
        // Size probe only: the value's presence is the answer.
        RegQueryValueExW(key, &value_name(), None, None, None, Some(&mut 0_u32)) == WIN32_ERROR(0)
    })
    .unwrap_or(false)
}

/// Adds or removes the Run value so the shell launches with this executable
/// at login. The executable path is quoted because `Program Files` has a
/// space in it.
pub fn set_launch_at_login(enabled: bool) -> Result<(), String> {
    let status = if enabled {
        let exe = std::env::current_exe().map_err(|error| format!("无法确定程序路径：{error}"))?;
        let command = format!("\"{}\"", exe.to_string_lossy());
        let mut data: Vec<u8> = command.encode_utf16().flat_map(u16::to_le_bytes).collect();
        data.extend_from_slice(&[0, 0]);
        with_run_key(KEY_SET_VALUE, |key| unsafe {
            RegSetValueExW(key, &value_name(), None, REG_SZ, Some(&data))
        })
    } else {
        with_run_key(KEY_SET_VALUE, |key| unsafe {
            // Deleting an absent value is not an error: the goal state is
            // "no value", whichever way we get there.
            let status = RegDeleteKeyValueW(key, PCWSTR::null(), &value_name());
            if status == WIN32_ERROR(2) {
                WIN32_ERROR(0)
            } else {
                status
            }
        })
    };
    status
        .and_then(|code| {
            if code == WIN32_ERROR(0) {
                Ok(())
            } else {
                Err(code)
            }
        })
        .map_err(|code| format!("更新启动项失败（Win32 {}）", code.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Round-trips the real Run key of the current user and always leaves it
    /// removed again, so a test run never changes what starts at login.
    #[test]
    fn run_value_round_trips() {
        if is_enabled() {
            return; // the user already asked for autostart: leave it alone
        }
        set_launch_at_login(true).expect("write the Run value");
        assert!(is_enabled());
        set_launch_at_login(false).expect("remove the Run value");
        assert!(!is_enabled());
    }
}
