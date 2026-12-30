//! Background HTTP check, streaming download, SHA-256 verification, and
//! caching state machine for the cross-platform self-updater.

use std::fmt::Write as _;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::install::{apply_platform_update, extract_and_verify_archive};
use super::{
    ApplyOutcome, LATEST_RELEASE_API_URL, ReleaseAsset, ReleaseInfo, UpdateEvaluation,
    UpdateTaskSnapshot, evaluate_release_response, is_safe_release_download_url, normalize_version,
    parse_sha256_sums,
};

/// Upper bound on downloaded update archives (512 MiB).
const MAX_ARCHIVE_BYTES: u64 = 512 * 1024 * 1024;
/// Upper bound on `SHA256SUMS.txt` payload size (256 KiB).
const MAX_CHECKSUMS_BYTES: u64 = 256 * 1024;
/// Streaming buffer chunk size (32 KiB).
const STREAM_CHUNK_BYTES: usize = 32 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StagedMarker {
    version: String,
    asset_name: String,
    sha256: String,
    staged_path: String,
}

struct UpdaterState {
    snapshot: UpdateTaskSnapshot,
    active_release: Option<ReleaseInfo>,
    staged: Option<StagedMarker>,
}

impl Default for UpdaterState {
    fn default() -> Self {
        Self {
            snapshot: UpdateTaskSnapshot::Idle,
            active_release: None,
            staged: None,
        }
    }
}

static STATE: OnceLock<Mutex<UpdaterState>> = OnceLock::new();
static CANCEL_FLAG: AtomicBool = AtomicBool::new(false);
static JOB_SEQ: AtomicU64 = AtomicU64::new(0);

fn state_lock() -> &'static Mutex<UpdaterState> {
    STATE.get_or_init(|| Mutex::new(UpdaterState::default()))
}

fn set_snapshot(job_id: u64, snapshot: UpdateTaskSnapshot) {
    if JOB_SEQ.load(Ordering::SeqCst) != job_id {
        return;
    }
    if let Ok(mut guard) = state_lock().lock() {
        guard.snapshot = snapshot;
    }
}

/// Builds a TLS-configured `ureq` agent backed by `rustls` + `ring` + `WebPKI`
/// root certificates, matching `mc-identity`.
fn http_agent_builder(
    timeout: Duration,
) -> ureq::config::ConfigBuilder<ureq::typestate::AgentScope> {
    static INIT: std::sync::Once = std::sync::Once::new();
    INIT.call_once(|| {
        #[allow(deprecated)]
        let _ = rustls::crypto::ring::default_provider().install_default();
    });
    let tls = ureq::tls::TlsConfig::builder()
        .provider(ureq::tls::TlsProvider::Rustls)
        .root_certs(ureq::tls::RootCerts::WebPki)
        .build();
    ureq::Agent::config_builder()
        .user_agent(concat!("MiConnectLite/", env!("CARGO_PKG_VERSION")))
        .tls_config(tls)
        .timeout_global(Some(timeout))
        .http_status_as_error(false)
}

/// Synchronously checks GitHub's `/releases/latest` endpoint against
/// `current_version`.
#[must_use]
pub fn check_latest_release(current_version: &str) -> UpdateEvaluation {
    let agent: ureq::Agent = http_agent_builder(Duration::from_secs(15)).build().into();
    let response = match agent
        .get(LATEST_RELEASE_API_URL)
        .header("Accept", "application/vnd.github+json")
        .call()
    {
        Ok(resp) => resp,
        Err(error) => {
            return UpdateEvaluation::Failed {
                message: format!("无法连接 GitHub：{error}"),
            };
        }
    };
    let status = response.status().as_u16();
    let body = match response.into_body().read_to_string() {
        Ok(text) => text,
        Err(error) => {
            return UpdateEvaluation::Failed {
                message: format!("读取更新响应失败：{error}"),
            };
        }
    };
    evaluate_release_response(status, &body, current_version)
}

/// Returns the latest snapshot of the shared self-updater state machine.
#[must_use]
pub fn poll_state() -> UpdateTaskSnapshot {
    state_lock().lock().map_or_else(
        |_| UpdateTaskSnapshot::default(),
        |guard| guard.snapshot.clone(),
    )
}

/// Cancels any active download/extraction job and restores the state to
/// `Available` when release metadata is present.
pub fn cancel_download() -> UpdateTaskSnapshot {
    CANCEL_FLAG.store(true, Ordering::SeqCst);
    let _ = JOB_SEQ.fetch_add(1, Ordering::SeqCst);
    if let Ok(mut guard) = state_lock().lock() {
        let next = match guard.active_release.clone() {
            Some(release) => UpdateTaskSnapshot::Available { release },
            None => UpdateTaskSnapshot::Idle,
        };
        guard.snapshot = next.clone();
        return next;
    }
    UpdateTaskSnapshot::Idle
}

/// Starts a background release check. When `auto_download` is `true` and a
/// newer release with a verified asset is found, the background worker
/// automatically proceeds to download, verify, and stage it (with
/// `auto_apply = false` so the user decides when to restart).
pub fn start_check(current_version: &str, auto_download: bool) -> UpdateTaskSnapshot {
    if let Ok(guard) = state_lock().lock()
        && matches!(
            guard.snapshot,
            UpdateTaskSnapshot::Checking
                | UpdateTaskSnapshot::Downloading { .. }
                | UpdateTaskSnapshot::Verifying { .. }
                | UpdateTaskSnapshot::Extracting { .. }
                | UpdateTaskSnapshot::Applying { .. }
                | UpdateTaskSnapshot::Restarting { .. }
        )
    {
        return guard.snapshot.clone();
    }
    CANCEL_FLAG.store(false, Ordering::SeqCst);
    let job_id = JOB_SEQ.fetch_add(1, Ordering::SeqCst) + 1;
    let current = current_version.to_owned();
    if let Ok(mut guard) = state_lock().lock() {
        guard.snapshot = UpdateTaskSnapshot::Checking;
    }

    std::thread::Builder::new()
        .name("mcl-update-check".to_owned())
        .spawn(move || {
            let evaluation = check_latest_release(&current);
            match evaluation {
                UpdateEvaluation::UpToDate { latest_tag } => {
                    if let Ok(mut guard) = state_lock().lock()
                        && JOB_SEQ.load(Ordering::SeqCst) == job_id
                    {
                        guard.active_release = None;
                        guard.staged = None;
                        guard.snapshot = UpdateTaskSnapshot::UpToDate { latest_tag };
                    }
                }
                UpdateEvaluation::Failed { message } => {
                    set_snapshot(
                        job_id,
                        UpdateTaskSnapshot::Failed {
                            message,
                            release_url: None,
                            version: None,
                        },
                    );
                }
                UpdateEvaluation::UpdateAvailable {
                    release: Some(release),
                    ..
                } => {
                    let release = *release;
                    let can_auto = auto_download && release.can_self_update();
                    if let Ok(mut guard) = state_lock().lock()
                        && JOB_SEQ.load(Ordering::SeqCst) == job_id
                    {
                        guard.active_release = Some(release.clone());
                        if !can_auto {
                            guard.snapshot = UpdateTaskSnapshot::Available {
                                release: release.clone(),
                            };
                        }
                    }
                    if can_auto {
                        run_download_and_stage(job_id, release, false);
                    }
                }
                UpdateEvaluation::UpdateAvailable {
                    latest_version,
                    release_url,
                    title,
                    release: None,
                } => {
                    let fallback = ReleaseInfo {
                        tag: latest_version,
                        name: title,
                        html_url: release_url,
                        notes: None,
                        asset: None,
                        checksums_url: None,
                    };
                    if let Ok(mut guard) = state_lock().lock()
                        && JOB_SEQ.load(Ordering::SeqCst) == job_id
                    {
                        guard.active_release = Some(fallback.clone());
                        guard.snapshot = UpdateTaskSnapshot::Available { release: fallback };
                    }
                }
            }
        })
        .ok();

    UpdateTaskSnapshot::Checking
}

/// Starts downloading, verifying, and staging `release` (or the previously
/// discovered `active_release` when `release` is `None`).
pub fn start_download(
    release: Option<ReleaseInfo>,
    auto_apply: bool,
) -> Result<UpdateTaskSnapshot, String> {
    let target = {
        let guard = state_lock()
            .lock()
            .map_err(|_| "更新器状态锁异常".to_owned())?;
        if matches!(
            guard.snapshot,
            UpdateTaskSnapshot::Downloading { .. }
                | UpdateTaskSnapshot::Verifying { .. }
                | UpdateTaskSnapshot::Extracting { .. }
                | UpdateTaskSnapshot::Applying { .. }
                | UpdateTaskSnapshot::Restarting { .. }
        ) {
            return Ok(guard.snapshot.clone());
        }
        release
            .or_else(|| guard.active_release.clone())
            .ok_or_else(|| "当前没有可下载的更新版本，请先检查更新".to_owned())?
    };

    if !target.matches_target(std::env::consts::OS, std::env::consts::ARCH) {
        return Err("未提供适配当前版本和架构的可验证更新包，保留当前版本".to_owned());
    }

    CANCEL_FLAG.store(false, Ordering::SeqCst);
    let job_id = JOB_SEQ.fetch_add(1, Ordering::SeqCst) + 1;
    let total_bytes = target.asset.as_ref().map_or(0, |a| a.size);
    let initial = UpdateTaskSnapshot::Downloading {
        version: target.tag.clone(),
        downloaded_bytes: 0,
        total_bytes,
        auto_apply,
    };
    if let Ok(mut guard) = state_lock().lock() {
        guard.active_release = Some(target.clone());
        guard.snapshot = initial.clone();
    }

    std::thread::Builder::new()
        .name("mcl-update-download".to_owned())
        .spawn(move || {
            run_download_and_stage(job_id, target, auto_apply);
        })
        .map_err(|error| format!("无法启动更新下载线程：{error}"))?;

    Ok(initial)
}

/// Applies the staged update payload and schedules a relaunch.
///
/// When `Ok(ApplyOutcome { should_exit: true, .. })` is returned, the caller
/// must immediately stop background services and terminate the current process.
pub fn apply_staged_update() -> Result<ApplyOutcome, String> {
    let (marker, release_url) = {
        let mut guard = state_lock()
            .lock()
            .map_err(|_| "更新器状态锁异常".to_owned())?;
        let Some(marker) = guard.staged.clone() else {
            return Err("尚未下载就绪的更新包，请先下载更新".to_owned());
        };
        let url = guard
            .active_release
            .as_ref()
            .map_or_else(|| super::RELEASES_URL.to_owned(), |r| r.html_url.clone());
        guard.snapshot = UpdateTaskSnapshot::Applying {
            version: marker.version.clone(),
        };
        (marker, url)
    };

    let staged_path = PathBuf::from(&marker.staged_path);
    if !staged_payload_valid(&marker) {
        let message = "预下载的更新文件已失效，请重新下载".to_owned();
        if let Ok(mut guard) = state_lock().lock() {
            guard.staged = None;
            guard.snapshot = UpdateTaskSnapshot::Failed {
                message: message.clone(),
                release_url: Some(release_url),
                version: Some(marker.version),
            };
        }
        return Err(message);
    }

    match apply_platform_update(&staged_path) {
        Ok(()) => {
            if let Ok(mut guard) = state_lock().lock() {
                guard.snapshot = UpdateTaskSnapshot::Restarting {
                    version: marker.version.clone(),
                };
            }
            Ok(ApplyOutcome {
                should_exit: true,
                version: marker.version,
            })
        }
        Err(message) => {
            if let Ok(mut guard) = state_lock().lock() {
                guard.snapshot = UpdateTaskSnapshot::Failed {
                    message: message.clone(),
                    release_url: Some(release_url),
                    version: Some(marker.version),
                };
            }
            Err(message)
        }
    }
}

/// Removes stale cached update directories from previous versions on startup.
pub fn cleanup_stale_updates(current_version: &str) {
    let Ok(root) = updates_cache_root() else {
        return;
    };
    let Ok(entries) = fs::read_dir(&root) else {
        return;
    };
    let current_norm = normalize_version(current_version);
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if !super::is_newer(name, current_norm) {
            let _ = fs::remove_dir_all(&path);
        }
    }
}

fn run_download_and_stage(job_id: u64, release: ReleaseInfo, auto_apply: bool) {
    match download_and_stage_inner(job_id, &release, auto_apply) {
        Ok(marker) => {
            if JOB_SEQ.load(Ordering::SeqCst) != job_id || CANCEL_FLAG.load(Ordering::SeqCst) {
                return;
            }
            if let Ok(mut guard) = state_lock().lock() {
                guard.staged = Some(marker.clone());
                guard.snapshot = UpdateTaskSnapshot::ReadyToInstall {
                    version: marker.version,
                    release_url: release.html_url,
                    staged_path: marker.staged_path,
                    auto_apply,
                };
            }
        }
        Err(DownloadError::Cancelled) => {}
        Err(DownloadError::Failed(message)) => {
            set_snapshot(
                job_id,
                UpdateTaskSnapshot::Failed {
                    message,
                    release_url: Some(release.html_url),
                    version: Some(release.tag),
                },
            );
        }
    }
}

enum DownloadError {
    Cancelled,
    Failed(String),
}

fn download_and_stage_inner(
    job_id: u64,
    release: &ReleaseInfo,
    auto_apply: bool,
) -> Result<StagedMarker, DownloadError> {
    if !release.matches_target(std::env::consts::OS, std::env::consts::ARCH) {
        return Err(DownloadError::Failed(
            "更新包与当前版本或架构不匹配".to_owned(),
        ));
    }
    let asset = release
        .asset
        .as_ref()
        .ok_or_else(|| DownloadError::Failed("未找到适配本机架构的安装包".to_owned()))?;
    let checksums_url = release.checksums_url.as_deref().ok_or_else(|| {
        DownloadError::Failed("该 Release 缺少 SHA256SUMS.txt 校验文件".to_owned())
    })?;

    let expected_sha = fetch_expected_sha256(checksums_url, &asset.name)?;
    check_cancelled(job_id)?;

    let version_dir = update_version_dir(&release.tag).map_err(DownloadError::Failed)?;
    let marker_path = version_dir.join(".ready.json");
    if let Some(cached) =
        load_valid_cached_marker(&marker_path, &release.tag, &asset.name, &expected_sha)
    {
        return Ok(cached);
    }

    fs::create_dir_all(&version_dir)
        .map_err(|error| DownloadError::Failed(format!("无法创建更新缓存目录：{error}")))?;
    let payload_path = version_dir.join(&asset.name);
    let partial_path = version_dir.join(format!("{}.part", asset.name));

    let computed_sha = stream_download_archive(job_id, release, asset, &partial_path, auto_apply)?;
    check_cancelled(job_id)?;

    set_snapshot(
        job_id,
        UpdateTaskSnapshot::Verifying {
            version: release.tag.clone(),
            auto_apply,
        },
    );
    if computed_sha != expected_sha {
        let _ = fs::remove_file(&partial_path);
        return Err(DownloadError::Failed(
            "安装包 SHA-256 校验不匹配，已中止更新以保障安全".to_owned(),
        ));
    }

    let _ = fs::remove_file(&payload_path);
    fs::rename(&partial_path, &payload_path)
        .map_err(|error| DownloadError::Failed(format!("保存更新包失败：{error}")))?;

    set_snapshot(
        job_id,
        UpdateTaskSnapshot::Extracting {
            version: release.tag.clone(),
            auto_apply,
        },
    );
    let staging_dir = version_dir.join("staged");
    let _ = fs::remove_dir_all(&staging_dir);
    fs::create_dir_all(&staging_dir)
        .map_err(|error| DownloadError::Failed(format!("无法创建解压目录：{error}")))?;

    let staged_payload =
        extract_and_verify_archive(&payload_path, &staging_dir).map_err(DownloadError::Failed)?;
    check_cancelled(job_id)?;

    let marker = StagedMarker {
        version: release.tag.clone(),
        asset_name: asset.name.clone(),
        sha256: expected_sha,
        staged_path: staged_payload.to_string_lossy().into_owned(),
    };
    if let Ok(json) = serde_json::to_vec_pretty(&marker) {
        let _ = fs::write(&marker_path, json);
    }
    let _ = fs::remove_file(&payload_path);
    Ok(marker)
}

fn fetch_expected_sha256(checksums_url: &str, asset_name: &str) -> Result<String, DownloadError> {
    if !is_safe_release_download_url(checksums_url) {
        return Err(DownloadError::Failed("校验文件链接不受信任".to_owned()));
    }
    let agent: ureq::Agent = http_agent_builder(Duration::from_secs(20)).build().into();
    let response = agent
        .get(checksums_url)
        .call()
        .map_err(|error| DownloadError::Failed(format!("下载校验文件失败：{error}")))?;
    let status = response.status().as_u16();
    if status != 200 {
        return Err(DownloadError::Failed(format!(
            "下载 SHA256SUMS.txt 失败（HTTP {status}）"
        )));
    }
    let mut reader = response.into_body().into_reader().take(MAX_CHECKSUMS_BYTES);
    let mut text = String::new();
    reader
        .read_to_string(&mut text)
        .map_err(|error| DownloadError::Failed(format!("读取校验文件失败：{error}")))?;
    parse_sha256_sums(&text, asset_name).map_err(DownloadError::Failed)
}

fn stream_download_archive(
    job_id: u64,
    release: &ReleaseInfo,
    asset: &ReleaseAsset,
    partial_path: &Path,
    auto_apply: bool,
) -> Result<String, DownloadError> {
    if !is_safe_release_download_url(&asset.download_url) {
        return Err(DownloadError::Failed("安装包下载链接不受信任".to_owned()));
    }
    let agent: ureq::Agent = http_agent_builder(Duration::from_secs(300)).build().into();
    let response = agent
        .get(&asset.download_url)
        .call()
        .map_err(|error| DownloadError::Failed(format!("下载更新包失败：{error}")))?;
    let status = response.status().as_u16();
    if status != 200 {
        return Err(DownloadError::Failed(format!(
            "下载更新包失败（HTTP {status}）"
        )));
    }
    let content_length = response
        .headers()
        .get("content-length")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(asset.size);
    if content_length > MAX_ARCHIVE_BYTES {
        return Err(DownloadError::Failed("更新包体积超过安全上限".to_owned()));
    }

    let mut file = File::create(partial_path)
        .map_err(|error| DownloadError::Failed(format!("创建临时更新文件失败：{error}")))?;
    let mut reader = response.into_body().into_reader();
    let mut hasher = Sha256::new();
    let mut buf = vec![0_u8; STREAM_CHUNK_BYTES];
    let mut downloaded: u64 = 0;
    let mut last_reported: u64 = 0;

    set_snapshot(
        job_id,
        UpdateTaskSnapshot::Downloading {
            version: release.tag.clone(),
            downloaded_bytes: 0,
            total_bytes: content_length,
            auto_apply,
        },
    );

    loop {
        if let Err(err) = check_cancelled(job_id) {
            drop(file);
            let _ = fs::remove_file(partial_path);
            return Err(err);
        }
        let read = reader.read(&mut buf).map_err(|error| {
            let _ = fs::remove_file(partial_path);
            DownloadError::Failed(format!("读取更新数据流失败：{error}"))
        })?;
        if read == 0 {
            break;
        }
        downloaded = downloaded.saturating_add(read as u64);
        if downloaded > MAX_ARCHIVE_BYTES {
            drop(file);
            let _ = fs::remove_file(partial_path);
            return Err(DownloadError::Failed("更新包体积超过安全上限".to_owned()));
        }
        hasher.update(&buf[..read]);
        file.write_all(&buf[..read]).map_err(|error| {
            let _ = fs::remove_file(partial_path);
            DownloadError::Failed(format!("写入更新包失败：{error}"))
        })?;

        if downloaded.saturating_sub(last_reported) >= 128 * 1024
            || (content_length > 0 && downloaded >= content_length)
        {
            last_reported = downloaded;
            set_snapshot(
                job_id,
                UpdateTaskSnapshot::Downloading {
                    version: release.tag.clone(),
                    downloaded_bytes: downloaded,
                    total_bytes: content_length,
                    auto_apply,
                },
            );
        }
    }

    file.flush()
        .map_err(|error| DownloadError::Failed(format!("刷新更新包到磁盘失败：{error}")))?;

    Ok(sha256_hex(hasher))
}

fn sha256_hex(hasher: Sha256) -> String {
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(64);
    for byte in digest {
        let _ = write!(&mut hex, "{byte:02x}");
    }
    hex
}

fn check_cancelled(job_id: u64) -> Result<(), DownloadError> {
    if CANCEL_FLAG.load(Ordering::SeqCst) || JOB_SEQ.load(Ordering::SeqCst) != job_id {
        return Err(DownloadError::Cancelled);
    }
    Ok(())
}

fn load_valid_cached_marker(
    marker_path: &Path,
    version: &str,
    asset_name: &str,
    expected_sha: &str,
) -> Option<StagedMarker> {
    let raw = fs::read(marker_path).ok()?;
    let marker: StagedMarker = serde_json::from_slice(&raw).ok()?;
    if marker.version == version
        && marker.asset_name == asset_name
        && marker.sha256 == expected_sha
        && staged_payload_valid(&marker)
    {
        Some(marker)
    } else {
        None
    }
}

fn staged_payload_valid(marker: &StagedMarker) -> bool {
    let path = Path::new(&marker.staged_path);
    #[cfg(target_os = "windows")]
    {
        let Ok(root) = update_version_dir(&marker.version) else {
            return false;
        };
        if marker.asset_name != super::WINDOWS_ASSET
            || path != root.join("staged").join(super::WINDOWS_ASSET)
        {
            return false;
        }
        // This edition stages the verified EXE itself. Recheck it on cache reuse
        // and again before replacement, even if its metadata hasn't changed.
        windows_digest_matches(path, &marker.sha256)
    }
    #[cfg(not(target_os = "windows"))]
    path.exists()
}

#[cfg(any(target_os = "windows", test))]
fn windows_digest_matches(path: &Path, expected: &str) -> bool {
    let Ok(mut file) = File::open(path) else {
        return false;
    };
    if !file
        .metadata()
        .is_ok_and(|m| m.is_file() && m.len() <= MAX_ARCHIVE_BYTES)
    {
        return false;
    }
    let mut hasher = Sha256::new();
    let mut buf = vec![0_u8; STREAM_CHUNK_BYTES];
    loop {
        match file.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => hasher.update(&buf[..n]),
            Err(_) => return false,
        }
    }
    sha256_hex(hasher) == expected
}

fn updates_cache_root() -> Result<PathBuf, String> {
    #[cfg(target_os = "macos")]
    {
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .ok_or_else(|| "无法定位用户主目录".to_owned())?;
        Ok(home
            .join("Library")
            .join("Caches")
            .join("com.cakeal.miconnectlite")
            .join("updates"))
    }
    #[cfg(target_os = "windows")]
    {
        let base = std::env::var_os("LOCALAPPDATA")
            .filter(|base| !base.is_empty())
            .map(PathBuf::from)
            .filter(|base| base.is_absolute())
            .ok_or_else(|| "无法定位当前用户的本地应用数据目录".to_owned())?;
        Ok(base.join("MiConnectLiteWindows").join("updates"))
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        Err("当前系统暂不支持应用内更新".to_owned())
    }
}

fn update_version_dir(tag: &str) -> Result<PathBuf, String> {
    let safe_ver: String = normalize_version(tag)
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '.' || *c == '-' || *c == '_')
        .collect();
    if !super::valid_release_tag(tag) {
        return Err("更新版本号无效".to_owned());
    }
    Ok(updates_cache_root()?.join(safe_ver))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cached_executable_must_still_match_the_published_checksum() {
        let path = std::env::temp_dir().join(format!("mcl-os2-cache-test-{}", std::process::id()));
        let data = b"test executable";
        let expected = sha256_hex(Sha256::new_with_prefix(data));
        fs::write(&path, data).expect("create test data");
        assert!(windows_digest_matches(&path, &expected));
        fs::write(&path, b"changed").expect("modify test data");
        assert!(!windows_digest_matches(&path, &expected));
        fs::remove_file(&path).expect("remove test data");
        assert!(!windows_digest_matches(&path, &expected));
    }
}
