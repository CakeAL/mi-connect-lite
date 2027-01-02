//! Native Windows `WinRT` Wi-Fi Direct Autonomous Group Owner backend.
//!
//! Shared between the `mcl p2p-probe` CLI diagnostic and the GPUI desktop shell
//! so platform P2P lifecycle, conflict detection (`ResourceInUse` / Mobile
//! Hotspot), and virtual-adapter IP diffing live in one place.

use std::net::Ipv4Addr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use windows::Devices::WiFiDirect::{
    WiFiDirectAdvertisementPublisher, WiFiDirectAdvertisementPublisherStatus,
    WiFiDirectAdvertisementPublisherStatusChangedEventArgs, WiFiDirectConnectionListener,
    WiFiDirectConnectionRequestedEventArgs, WiFiDirectError,
};
use windows::Foundation::TypedEventHandler;

use mc_proto::link_upgrade::{KcpConfig, WifiCapabilities, WifiP2pConfig};

use crate::p2p::{
    InterfaceDiff, LocalIpv4Interface, P2pBackend, P2pBackendStatus, P2pGoDiagnostics,
    analyze_p2p_interface_diff,
};

/// Shared event state updated by `WinRT` publisher/listener callbacks.
#[derive(Debug, Default)]
struct WinrtGoSharedState {
    publisher_status: Option<String>,
    publisher_error: Option<String>,
    incoming_requests: u32,
    last_peer_name: Option<String>,
}

/// Enumerates non-loopback local IPv4 addresses via `if-addrs`.
#[must_use]
pub fn list_local_ipv4_interfaces() -> Vec<LocalIpv4Interface> {
    if_addrs::get_if_addrs()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|iface| match iface.addr.ip() {
            std::net::IpAddr::V4(ip) if !ip.is_loopback() && !ip.is_unspecified() => {
                Some(LocalIpv4Interface {
                    name: iface.name,
                    ip,
                })
            }
            _ => None,
        })
        .collect()
}

/// Translates a `WiFiDirectError` into an actionable Chinese diagnostic message.
fn describe_wifidirect_error(err: WiFiDirectError) -> Option<String> {
    if err == WiFiDirectError::Success {
        return None;
    }
    if err == WiFiDirectError::ResourceInUse {
        return Some(
            "检测到无线直连资源占用（ResourceInUse）：请先关闭 Windows 移动热点或其他投屏/直连软件后重试"
                .to_owned(),
        );
    }
    if err == WiFiDirectError::RadioNotAvailable {
        return Some("无线网卡不可用或 Wi-Fi 开关已关闭（RadioNotAvailable）".to_owned());
    }
    Some(format!("Wi-Fi Direct 错误：{err:?}"))
}

/// Formats `WiFiDirectAdvertisementPublisherStatus` as a compact label.
fn status_label(status: WiFiDirectAdvertisementPublisherStatus) -> &'static str {
    if status == WiFiDirectAdvertisementPublisherStatus::Created {
        "Created"
    } else if status == WiFiDirectAdvertisementPublisherStatus::Started {
        "Started"
    } else if status == WiFiDirectAdvertisementPublisherStatus::Stopped {
        "Stopped"
    } else if status == WiFiDirectAdvertisementPublisherStatus::Aborted {
        "Aborted"
    } else {
        "Unknown"
    }
}

/// Windows Wi-Fi Direct Autonomous GO backend driven by `WinRT`.
pub struct WindowsP2pBackend {
    publisher: Option<WiFiDirectAdvertisementPublisher>,
    status_token: Option<i64>,
    listener: Option<WiFiDirectConnectionListener>,
    conn_token: Option<i64>,
    shared: Arc<Mutex<WinrtGoSharedState>>,
    before_ifaces: Vec<LocalIpv4Interface>,
    active_config: Option<WifiP2pConfig>,
    last_diff: Option<InterfaceDiff>,
    last_error: Option<String>,
}

impl Default for WindowsP2pBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl WindowsP2pBackend {
    /// Creates an idle Windows Wi-Fi Direct backend.
    #[must_use]
    pub fn new() -> Self {
        Self {
            publisher: None,
            status_token: None,
            listener: None,
            conn_token: None,
            shared: Arc::new(Mutex::new(WinrtGoSharedState::default())),
            before_ifaces: Vec::new(),
            active_config: None,
            last_diff: None,
            last_error: None,
        }
    }

    /// Probes whether this host can instantiate a Wi-Fi Direct publisher.
    #[must_use]
    pub fn supports_autonomous_go() -> bool {
        WiFiDirectAdvertisementPublisher::new().is_ok()
    }

    /// Refreshes interface diffing and returns the latest GO diagnostics snapshot.
    #[must_use]
    pub fn probe_snapshot(&mut self) -> P2pGoDiagnostics {
        let after = list_local_ipv4_interfaces();
        let diff = if self.before_ifaces.is_empty() {
            analyze_p2p_interface_diff(&after, &after)
        } else {
            analyze_p2p_interface_diff(&self.before_ifaces, &after)
        };
        if let Some(ip) = diff.new_p2p_ip
            && let Some(cfg) = &mut self.active_config
            && let Some(kcp) = &mut cfg.kcp_config
        {
            kcp.ip = ip.to_string();
        }
        let shared = self
            .shared
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let publisher_status = self
            .publisher
            .as_ref()
            .and_then(|p| p.Status().ok())
            .map(|s| status_label(s).to_owned())
            .or_else(|| shared.publisher_status.clone())
            .unwrap_or_else(|| "Idle".to_owned());
        let diagnostics = P2pGoDiagnostics {
            publisher_status,
            publisher_error: shared.publisher_error.clone(),
            ssid: self.active_config.as_ref().map(|c| c.ssid.clone()),
            password: self.active_config.as_ref().map(|c| c.password.clone()),
            go_ipv4: diff.new_p2p_ip.or_else(|| {
                self.active_config
                    .as_ref()
                    .and_then(|c| c.server_ip().parse::<Ipv4Addr>().ok())
            }),
            preexisting_hotspot_ip: diff.preexisting_hotspot_ip,
            primary_ips_before: diff.primary_ips_before.clone(),
            primary_ips_intact: diff.primary_ips_intact,
            incoming_requests: shared.incoming_requests,
            last_peer_name: shared.last_peer_name.clone(),
            last_error: self.last_error.clone(),
        };
        self.last_diff = Some(diff);
        diagnostics
    }

    /// Starts an Autonomous GO with legacy SSID/passphrase and registers a
    /// connection listener plus `StatusChanged` conflict observer.
    #[allow(clippy::too_many_lines)]
    fn start_go_winrt(&mut self, port: u16) -> Result<WifiP2pConfig, String> {
        let before = list_local_ipv4_interfaces();
        self.before_ifaces.clone_from(&before);
        let pre_diff = analyze_p2p_interface_diff(&before, &before);
        if let Some(hotspot_ip) = pre_diff.preexisting_hotspot_ip {
            eprintln!(
                "[p2p] 预检提示：检测到本机已存在 {hotspot_ip}（可能已开启 Windows 移动热点）"
            );
        }

        if let Ok(mut guard) = self.shared.lock() {
            *guard = WinrtGoSharedState::default();
        }

        let publisher = WiFiDirectAdvertisementPublisher::new()
            .map_err(|e| format!("无法初始化 Wi-Fi Direct 广播器（可能缺少无线网卡）：{e}"))?;
        let adv = publisher
            .Advertisement()
            .map_err(|e| format!("读取 Wi-Fi Direct 广播配置失败：{e}"))?;
        adv.SetIsAutonomousGroupOwnerEnabled(true)
            .map_err(|e| format!("启用 Wi-Fi Direct Autonomous GO 失败：{e}"))?;

        let legacy = adv
            .LegacySettings()
            .map_err(|e| format!("获取 Wi-Fi Direct LegacySettings 失败：{e}"))?;
        legacy
            .SetIsEnabled(true)
            .map_err(|e| format!("启用 Wi-Fi Direct LegacySettings 失败：{e}"))?;

        let ssid = legacy.Ssid().map_or_default(|s| s.to_string_lossy());
        let password = legacy
            .Passphrase()
            .and_then(|cred| cred.Password())
            .map_or_default(|p| p.to_string_lossy());

        let shared_status = Arc::clone(&self.shared);
        let status_handler = TypedEventHandler::<
            WiFiDirectAdvertisementPublisher,
            WiFiDirectAdvertisementPublisherStatusChangedEventArgs,
        >::new(move |_sender, args| {
            if let Some(args) = args.as_ref()
                && let Ok(mut guard) = shared_status.lock()
            {
                if let Ok(st) = args.Status() {
                    guard.publisher_status = Some(status_label(st).to_owned());
                }
                if let Ok(err) = args.Error() {
                    guard.publisher_error = describe_wifidirect_error(err);
                }
            }
            Ok(())
        });
        let status_token = publisher.StatusChanged(&status_handler).ok();

        let listener = WiFiDirectConnectionListener::new().ok();
        let conn_token = listener.as_ref().and_then(|l| {
            let shared_conn = Arc::clone(&self.shared);
            let conn_handler = TypedEventHandler::<
                WiFiDirectConnectionListener,
                WiFiDirectConnectionRequestedEventArgs,
            >::new(move |_sender, args| {
                if let Some(args) = args.as_ref() {
                    let peer_name = args
                        .GetConnectionRequest()
                        .and_then(|req| req.DeviceInformation())
                        .and_then(|info| info.Name())
                        .map(|n| n.to_string_lossy())
                        .ok();
                    if let Ok(mut guard) = shared_conn.lock() {
                        guard.incoming_requests = guard.incoming_requests.saturating_add(1);
                        guard.last_peer_name = peer_name;
                    }
                }
                Ok(())
            });
            l.ConnectionRequested(&conn_handler).ok()
        });

        publisher.Start().map_err(|e| {
            let msg =
                format!("启动 Wi-Fi Direct GO 失败（若已开启 Windows 移动热点请先关闭）：{e}");
            self.last_error = Some(msg.clone());
            msg
        })?;

        self.publisher = Some(publisher);
        self.status_token = status_token;
        self.listener = listener;
        self.conn_token = conn_token;

        // Wait briefly for the publisher to transition to Started or Aborted.
        let deadline = Instant::now() + Duration::from_millis(1500);
        while Instant::now() < deadline {
            if let Some(pub_ref) = &self.publisher
                && let Ok(st) = pub_ref.Status()
            {
                if st == WiFiDirectAdvertisementPublisherStatus::Started {
                    break;
                }
                if st == WiFiDirectAdvertisementPublisherStatus::Aborted {
                    let detail = self
                        .shared
                        .lock()
                        .ok()
                        .and_then(|g| g.publisher_error.clone())
                        .unwrap_or_else(|| {
                            "Wi-Fi Direct GO 启动中止（请检查无线开关或 Windows 移动热点冲突）"
                                .to_owned()
                        });
                    self.stop_go();
                    self.last_error = Some(detail.clone());
                    return Err(detail);
                }
            }
            std::thread::sleep(Duration::from_millis(50));
        }

        // Poll briefly for the virtual adapter IPv4 to appear after publisher starts.
        let mut diff = analyze_p2p_interface_diff(&before, &list_local_ipv4_interfaces());
        let ip_deadline = Instant::now() + Duration::from_millis(800);
        while diff.new_p2p_ip.is_none()
            && diff.preexisting_hotspot_ip.is_none()
            && Instant::now() < ip_deadline
        {
            std::thread::sleep(Duration::from_millis(100));
            diff = analyze_p2p_interface_diff(&before, &list_local_ipv4_interfaces());
        }
        let go_ip = diff.new_p2p_ip.map_or_else(
            || {
                if diff.preexisting_hotspot_ip.is_none() {
                    "192.168.137.1".to_owned()
                } else {
                    String::new()
                }
            },
            |ip| ip.to_string(),
        );
        self.last_diff = Some(diff);

        let cfg = WifiP2pConfig {
            ssid,
            password,
            kcp_config: Some(KcpConfig {
                ip: go_ip,
                port: u32::from(port),
            }),
            ..WifiP2pConfig::default()
        };
        self.active_config = Some(cfg.clone());
        self.last_error = None;
        Ok(cfg)
    }
}

impl P2pBackend for WindowsP2pBackend {
    fn capabilities(&self) -> WifiCapabilities {
        if Self::supports_autonomous_go() {
            WifiCapabilities::from_bits(
                WifiCapabilities::BAND_5GHZ
                    | WifiCapabilities::STA_GO_CONCURRENCY
                    | WifiCapabilities::ROLE_GO
                    | WifiCapabilities::ROLE_GC,
            )
        } else {
            WifiCapabilities::default()
        }
    }

    fn start_go(&mut self, port: u16) -> Result<WifiP2pConfig, String> {
        self.stop_go();
        self.start_go_winrt(port)
    }

    fn stop_go(&mut self) {
        if let Some(listener) = self.listener.take()
            && let Some(token) = self.conn_token.take()
        {
            let _ = listener.RemoveConnectionRequested(token);
        }
        if let Some(publisher) = self.publisher.take() {
            if let Some(token) = self.status_token.take() {
                let _ = publisher.RemoveStatusChanged(token);
            }
            let _ = publisher.Stop();
        }
        self.active_config = None;
    }

    fn join_group(&mut self, _config: &WifiP2pConfig) -> Result<(), String> {
        Err("Windows 端默认作为 Autonomous GO 建群；GC 接入由实验性 wifi_join 模块负责".to_owned())
    }

    fn leave_group(&mut self) {
        self.stop_go();
    }

    fn status(&self) -> P2pBackendStatus {
        if let Some(cfg) = &self.active_config {
            P2pBackendStatus::GroupOwnerActive(cfg.clone())
        } else if let Some(reason) = &self.last_error {
            P2pBackendStatus::Unavailable {
                reason: reason.clone(),
            }
        } else {
            P2pBackendStatus::Idle
        }
    }
}

impl Drop for WindowsP2pBackend {
    fn drop(&mut self) {
        self.stop_go();
    }
}
