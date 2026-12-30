//! Platform-specific archive extraction, payload verification, atomic
//! self-replacement, and relaunch scheduling.

use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

/// Minimum valid size for a Windows release binary (1 MiB, matching `release.yml`).
#[cfg(any(target_os = "windows", test))]
const MIN_WINDOWS_EXE_BYTES: u64 = 1024 * 1024;
/// Maximum allowed uncompressed size when extracting `MiConnectLite.exe` (512 MiB).
const MAX_UNCOMPRESSED_EXE_BYTES: u64 = 512 * 1024 * 1024;

/// Tests whether `dir` is writable by creating and immediately removing a
/// short-lived probe file.
#[must_use]
pub fn probe_dir_writable(dir: &Path) -> bool {
    let probe = dir.join(format!(".mcl-update-probe-{}", std::process::id()));
    let created = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe);
    if created.is_ok() {
        let _ = fs::remove_file(&probe);
        true
    } else {
        false
    }
}

/// Extracts `MiConnectLite.exe` from a Windows release `.zip` archive into
/// `staging_dir`, validating the PE header (`MZ`) and minimum byte length.
pub fn extract_windows_exe_from_zip(
    zip_path: &Path,
    staging_dir: &Path,
    min_bytes: u64,
) -> Result<PathBuf, String> {
    let file = File::open(zip_path).map_err(|error| format!("打开更新压缩包失败：{error}"))?;
    let mut archive =
        zip::ZipArchive::new(file).map_err(|error| format!("更新包 ZIP 格式损坏：{error}"))?;

    for idx in 0..archive.len() {
        let entry = archive
            .by_index(idx)
            .map_err(|error| format!("读取更新包条目失败：{error}"))?;
        if entry.is_dir() {
            continue;
        }
        let Some(enclosed) = entry.enclosed_name() else {
            continue;
        };
        let is_exe = enclosed
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.eq_ignore_ascii_case("MiConnectLite.exe"));
        if !is_exe {
            continue;
        }
        if entry.size() > MAX_UNCOMPRESSED_EXE_BYTES {
            return Err("更新包内可执行文件体积超出安全上限".to_owned());
        }
        let dest = staging_dir.join("MiConnectLite.exe");
        let mut out =
            File::create(&dest).map_err(|error| format!("创建临时可执行文件失败：{error}"))?;
        let mut limited = entry.take(MAX_UNCOMPRESSED_EXE_BYTES + 1);
        let copied = io::copy(&mut limited, &mut out)
            .map_err(|error| format!("解压更新程序失败：{error}"))?;
        if copied > MAX_UNCOMPRESSED_EXE_BYTES {
            let _ = fs::remove_file(&dest);
            return Err("解压后的更新程序体积超出安全上限".to_owned());
        }
        if copied < min_bytes {
            let _ = fs::remove_file(&dest);
            return Err(format!("更新程序体积异常（仅 {copied} 字节）"));
        }
        drop(out);
        validate_pe_header(&dest)?;
        return Ok(dest);
    }

    Err("更新压缩包中未找到 MiConnectLite.exe".to_owned())
}

fn validate_pe_header(exe_path: &Path) -> Result<(), String> {
    let mut file = File::open(exe_path).map_err(|error| format!("校验更新程序头失败：{error}"))?;
    let mut magic = [0_u8; 2];
    file.read_exact(&mut magic)
        .map_err(|error| format!("读取更新程序头失败：{error}"))?;
    if &magic != b"MZ" {
        let _ = fs::remove_file(exe_path);
        return Err("更新程序不是有效的 Windows 可执行文件".to_owned());
    }
    Ok(())
}

/// Check that the non-archive Windows asset is the expected x86-64 PE32+
/// executable. SHA-256 validation is performed by the update engine.
#[cfg(any(target_os = "windows", test))]
fn stage_windows_exe(payload: &Path, staging_dir: &Path) -> Result<PathBuf, String> {
    use std::io::{Seek, SeekFrom};

    if payload.file_name().and_then(|n| n.to_str()) != Some(super::WINDOWS_ASSET) {
        return Err("需要 HyperOS 2 兼容版 Windows x64 可执行文件".to_owned());
    }
    let mut file = File::open(payload).map_err(|err| format!("打开更新程序失败：{err}"))?;
    let size = file
        .metadata()
        .map_err(|err| format!("读取更新程序信息失败：{err}"))?
        .len();
    if !(MIN_WINDOWS_EXE_BYTES..=MAX_UNCOMPRESSED_EXE_BYTES).contains(&size) {
        return Err("更新程序体积异常".to_owned());
    }
    let mut dos = [0_u8; 64];
    file.read_exact(&mut dos)
        .map_err(|err| format!("读取更新程序头失败：{err}"))?;
    let offset = u32::from_le_bytes([dos[60], dos[61], dos[62], dos[63]]);
    let mut pe = [0_u8; 26];
    if &dos[..2] != b"MZ"
        || offset < 64
        || file.seek(SeekFrom::Start(u64::from(offset))).is_err()
        || file.read_exact(&mut pe).is_err()
        || &pe[..4] != b"PE\0\0"
        || u16::from_le_bytes([pe[4], pe[5]]) != 0x8664
        || u16::from_le_bytes([pe[24], pe[25]]) != 0x20b
    {
        return Err("更新程序不是有效的 Windows x64 可执行文件".to_owned());
    }
    drop(file);
    let staged = staging_dir.join(super::WINDOWS_ASSET);
    fs::rename(payload, &staged).map_err(|err| format!("暂存更新程序失败：{err}"))?;
    Ok(staged)
}

/// Stages and validates the platform release artifact in `staging_dir`,
/// returning the path to the ready-to-install payload (`.exe` on Windows,
/// `.app` on macOS).
pub(super) fn extract_and_verify_archive(
    zip_path: &Path,
    staging_dir: &Path,
) -> Result<PathBuf, String> {
    #[cfg(target_os = "windows")]
    {
        stage_windows_exe(zip_path, staging_dir)
    }
    #[cfg(target_os = "macos")]
    {
        extract_macos_app_bundle(zip_path, staging_dir)
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = (zip_path, staging_dir);
        Err("当前操作系统暂不支持应用内自动替换，请前往 GitHub 手动下载".to_owned())
    }
}

/// Replaces the currently running application with `staged_payload` and
/// schedules its relaunch after the current process exits.
pub(super) fn apply_platform_update(staged_payload: &Path) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    {
        apply_windows_update(staged_payload)
    }
    #[cfg(target_os = "macos")]
    {
        apply_macos_update(staged_payload)
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = staged_payload;
        Err("当前操作系统暂不支持应用内自动替换".to_owned())
    }
}

#[cfg(target_os = "windows")]
fn apply_windows_update(staged_exe: &Path) -> Result<(), String> {
    use std::os::windows::process::CommandExt as _;
    use std::process::Command;

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    let current_exe =
        std::env::current_exe().map_err(|error| format!("无法定位当前程序路径：{error}"))?;
    let parent = current_exe
        .parent()
        .ok_or_else(|| "无法定位当前程序所在目录".to_owned())?;
    if !probe_dir_writable(parent) {
        return Err(
            "当前安装目录无写入权限（如 Program Files），请前往 GitHub 手动下载覆盖或移动到用户目录"
                .to_owned(),
        );
    }

    self_replace::self_replace(staged_exe).map_err(|error| format!("替换当前程序失败：{error}"))?;

    let mut relaunch = Command::new(&current_exe);
    relaunch
        .arg("--wait-for-exit")
        .arg(std::process::id().to_string())
        .creation_flags(CREATE_NO_WINDOW);
    relaunch
        .spawn()
        .map_err(|error| format!("新版本已写入，但自动重启失败：{error}，请手动重新打开应用"))?;

    if let Some(staging_parent) = staged_exe.parent() {
        let _ = fs::remove_dir_all(staging_parent);
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn extract_macos_app_bundle(zip_path: &Path, staging_dir: &Path) -> Result<PathBuf, String> {
    use std::process::Command;

    let ditto = Command::new("/usr/bin/ditto")
        .args(["-x", "-k"])
        .arg(zip_path)
        .arg(staging_dir)
        .output()
        .map_err(|error| format!("调用 ditto 解压失败：{error}"))?;
    if !ditto.status.success() {
        let detail = String::from_utf8_lossy(&ditto.stderr).trim().to_owned();
        return Err(format!("解压 macOS 更新包失败：{detail}"));
    }

    let app_bundle = staging_dir.join("MiConnectLite.app");
    let main_bin = app_bundle
        .join("Contents")
        .join("MacOS")
        .join("MiConnectLite");
    if !app_bundle.is_dir() || !main_bin.is_file() {
        return Err("更新压缩包中未找到完整的 MiConnectLite.app".to_owned());
    }

    let verify = Command::new("/usr/bin/codesign")
        .args(["--verify", "--deep", "--strict"])
        .arg(&app_bundle)
        .output()
        .map_err(|error| format!("无法校验新版本签名：{error}"))?;
    if !verify.status.success() {
        let detail = String::from_utf8_lossy(&verify.stderr).trim().to_owned();
        return Err(format!("新版本代码签名校验失败，已中止更新：{detail}"));
    }

    Ok(app_bundle)
}

#[cfg(target_os = "macos")]
fn resolve_running_macos_app_bundle() -> Result<PathBuf, String> {
    let exe = std::env::current_exe().map_err(|error| format!("无法定位当前应用路径：{error}"))?;
    let mut cursor = exe.as_path();
    let app_bundle = loop {
        if cursor.extension().and_then(|e| e.to_str()) == Some("app") {
            break cursor.to_path_buf();
        }
        let Some(parent) = cursor.parent() else {
            return Err(
                "当前不是从 .app 应用程序包运行（开发调试二进制不支持原地替换）".to_owned(),
            );
        };
        cursor = parent;
    };
    let canonical = app_bundle.canonicalize().unwrap_or(app_bundle);
    let path_str = canonical.to_string_lossy();
    if path_str.starts_with("/Volumes/") {
        return Err("请先将 MiConnectLite.app 移至「应用程序」文件夹后再自动更新".to_owned());
    }
    if path_str.contains("/AppTranslocation/") {
        return Err(
            "应用当前处于 macOS 随机只读隔离路径，请将其移至「应用程序」文件夹后重试".to_owned(),
        );
    }
    Ok(canonical)
}

#[cfg(target_os = "macos")]
fn apply_macos_update(staged_app: &Path) -> Result<(), String> {
    use std::process::{Command, Stdio};

    let target_app = resolve_running_macos_app_bundle()?;
    let target_parent = target_app
        .parent()
        .ok_or_else(|| "无法确定目标应用的父目录".to_owned())?;
    let work_dir = staged_app
        .parent()
        .ok_or_else(|| "无法确定暂存更新目录".to_owned())?;
    let backup_app =
        target_parent.join(format!(".MiConnectLite-backup-{}.app", std::process::id()));
    let script_path = work_dir.join("apply-update.sh");
    let script = build_macos_swap_script(
        std::process::id(),
        staged_app,
        &target_app,
        &backup_app,
        work_dir,
    );
    fs::write(&script_path, script).map_err(|error| format!("写入更新脚本失败：{error}"))?;

    if probe_dir_writable(target_parent) {
        Command::new("/bin/sh")
            .arg(&script_path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|error| format!("启动更新替换进程失败：{error}"))?;
        return Ok(());
    }

    // Target directory (such as system /Applications for a standard user)
    // requires administrator elevation via macOS's native authorization prompt.
    let shell_cmd = format!(
        "/bin/sh {} >/dev/null 2>&1 &",
        shell_quote(&script_path.to_string_lossy())
    );
    let apple_script = format!(
        "do shell script \"{}\" with administrator privileges",
        escape_applescript_string(&shell_cmd)
    );
    let output = Command::new("/usr/bin/osascript")
        .args(["-e", &apple_script])
        .output()
        .map_err(|error| format!("请求管理员授权失败：{error}"))?;
    if !output.status.success() {
        let detail = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        if detail.contains("-128") {
            return Err("已取消管理员授权，未替换当前应用".to_owned());
        }
        return Err(format!("需要管理员权限以替换应用：{detail}"));
    }
    Ok(())
}

#[cfg(any(target_os = "macos", test))]
fn shell_quote(raw: &str) -> String {
    let mut quoted = String::with_capacity(raw.len() + 2);
    quoted.push('\'');
    for ch in raw.chars() {
        if ch == '\'' {
            quoted.push_str("'\\''");
        } else {
            quoted.push(ch);
        }
    }
    quoted.push('\'');
    quoted
}

#[cfg(any(target_os = "macos", test))]
fn escape_applescript_string(raw: &str) -> String {
    raw.replace('\\', "\\\\").replace('"', "\\\"")
}

#[cfg(any(target_os = "macos", test))]
fn build_macos_swap_script(
    old_pid: u32,
    staged_app: &Path,
    target_app: &Path,
    backup_app: &Path,
    work_dir: &Path,
) -> String {
    let staged = shell_quote(&staged_app.to_string_lossy());
    let target = shell_quote(&target_app.to_string_lossy());
    let backup = shell_quote(&backup_app.to_string_lossy());
    let work = shell_quote(&work_dir.to_string_lossy());
    format!(
        "#!/bin/sh\n\
set -u\n\
OLD_PID={old_pid}\n\
STAGED={staged}\n\
TARGET={target}\n\
BACKUP={backup}\n\
WORK={work}\n\
i=0\n\
while kill -0 \"$OLD_PID\" 2>/dev/null; do\n\
  i=$((i + 1))\n\
  if [ \"$i\" -ge 150 ]; then\n\
    break\n\
  fi\n\
  sleep 0.1\n\
done\n\
/usr/bin/xattr -dr com.apple.quarantine \"$STAGED\" 2>/dev/null || true\n\
rm -rf \"$BACKUP\" 2>/dev/null || true\n\
if [ -d \"$TARGET\" ]; then\n\
  if ! mv \"$TARGET\" \"$BACKUP\"; then\n\
    exit 1\n\
  fi\n\
fi\n\
if ! mv \"$STAGED\" \"$TARGET\"; then\n\
  if [ -d \"$BACKUP\" ]; then\n\
    mv \"$BACKUP\" \"$TARGET\" 2>/dev/null || true\n\
  fi\n\
  exit 1\n\
fi\n\
rm -rf \"$BACKUP\" 2>/dev/null || true\n\
/usr/bin/open -n \"$TARGET\"\n\
rm -rf \"$WORK\" 2>/dev/null || true\n"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write as _;

    #[test]
    fn extracts_valid_pe_exe_from_zip_and_rejects_corrupt_header() {
        let dir = std::env::temp_dir().join(format!("mcl-update-zip-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("temp dir");

        let valid_zip = dir.join("valid.zip");
        {
            let file = File::create(&valid_zip).expect("create valid zip");
            let mut writer = zip::ZipWriter::new(file);
            writer
                .start_file(
                    "MiConnectLite.exe",
                    zip::write::SimpleFileOptions::default(),
                )
                .expect("start entry");
            let mut payload = vec![0_u8; 256];
            payload[0] = b'M';
            payload[1] = b'Z';
            writer.write_all(&payload).expect("write pe");
            writer.finish().expect("finish zip");
        }
        let stage_ok = dir.join("stage_ok");
        fs::create_dir_all(&stage_ok).expect("stage dir");
        let extracted =
            extract_windows_exe_from_zip(&valid_zip, &stage_ok, 128).expect("extract valid exe");
        assert!(extracted.is_file());
        assert_eq!(
            extracted.file_name().and_then(|n| n.to_str()),
            Some("MiConnectLite.exe")
        );

        let bad_zip = dir.join("bad.zip");
        {
            let file = File::create(&bad_zip).expect("create bad zip");
            let mut writer = zip::ZipWriter::new(file);
            writer
                .start_file(
                    "MiConnectLite.exe",
                    zip::write::SimpleFileOptions::default(),
                )
                .expect("start entry");
            writer.write_all(&vec![0xFF_u8; 256]).expect("write non-pe");
            writer.finish().expect("finish zip");
        }
        let stage_bad = dir.join("stage_bad");
        fs::create_dir_all(&stage_bad).expect("stage bad dir");
        assert!(extract_windows_exe_from_zip(&bad_zip, &stage_bad, 128).is_err());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn stages_only_the_hyperos2_x64_executable() {
        let dir = std::env::temp_dir().join(format!("mcl-os2-pe-{}", std::process::id()));
        let stage = dir.join("staged");
        fs::create_dir_all(&stage).expect("create stage");
        let exe = dir.join(crate::update::WINDOWS_ASSET);
        let mut payload = vec![0_u8; 1024 * 1024];
        payload[..2].copy_from_slice(b"MZ");
        payload[60] = 128;
        payload[128..132].copy_from_slice(b"PE\0\0");
        payload[152..154].copy_from_slice(&0x20b_u16.to_le_bytes());
        payload[132..134].copy_from_slice(&0xaa64_u16.to_le_bytes());
        fs::write(&exe, &payload).expect("write arm64 file");
        assert!(stage_windows_exe(&exe, &stage).is_err());
        payload[132..134].copy_from_slice(&0x8664_u16.to_le_bytes());
        let stock = dir.join("MiConnectLite.exe");
        fs::write(&stock, &payload).expect("write standard edition");
        assert!(stage_windows_exe(&stock, &stage).is_err());
        fs::write(&exe, &payload).expect("write x64 file");
        let staged = stage_windows_exe(&exe, &stage).expect("stage x64 payload");
        assert_eq!(fs::read(staged).expect("read staged payload"), payload);
        fs::remove_dir_all(dir).expect("clean up");
    }

    #[test]
    fn macos_swap_script_escapes_spaces_and_quotes() {
        let script = build_macos_swap_script(
            4242,
            Path::new("/tmp/o'neil/MiConnectLite.app"),
            Path::new("/Applications/Mi Connect Lite.app"),
            Path::new("/Applications/.backup.app"),
            Path::new("/tmp/o'neil"),
        );
        assert!(script.contains("OLD_PID=4242"));
        assert!(script.contains("STAGED='/tmp/o'\\''neil/MiConnectLite.app'"));
        assert!(script.contains("TARGET='/Applications/Mi Connect Lite.app'"));
        assert!(script.contains("/usr/bin/open -n \"$TARGET\""));
        assert_eq!(escape_applescript_string(r#"a "b" \c"#), r#"a \"b\" \\c"#);
    }
}
