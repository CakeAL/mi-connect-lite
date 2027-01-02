//! Native Windows WinRT Wi-Fi Direct Autonomous Group Owner backend.
//!
//! Mirrors the exact standard WinRT flow verified in official
//! `XiaomiPCManager 6.0.2.47` (`idmruntime.dll`):
//! `WiFiDirectAdvertisementPublisher` -> `SetIsAutonomousGroupOwnerEnabled(true)`
//! -> `LegacySettings` (`SetIsEnabled(true)`, `Ssid`, `Passphrase`) -> `Start()`.
//! Requires zero vendor-specific NIC drivers and only runs when the shared
//! [`mc_daemon::p2p::P2pUpgradePolicy`] authorizes upgrade (cross-subnet or
//! AP-isolated LAN with mutual BLE discovery, or opt-in `TYPE_PC (4)` `36018`).

use mc_daemon::p2p::{P2pBackend, P2pBackendStatus};
use mc_proto::link_upgrade::{WifiCapabilities, WifiP2pConfig};

#[cfg(windows)]
use windows::Devices::WiFiDirect::{
    WiFiDirectAdvertisementPublisher, WiFiDirectAdvertisementPublisherStatus,
};

/// Windows Wi-Fi Direct Autonomous GO backend driven by WinRT.
#[allow(dead_code)]
pub struct WindowsP2pBackend {
    publisher: Option<WiFiDirectAdvertisementPublisher>,
    active_config: Option<WifiP2pConfig>,
    last_error: Option<String>,
}

impl Default for WindowsP2pBackend {
    fn default() -> Self {
        Self::new()
    }
}

#[allow(dead_code)]
impl WindowsP2pBackend {
    /// Creates an idle Windows Wi-Fi Direct backend.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            publisher: None,
            active_config: None,
            last_error: None,
        }
    }

    /// Probes whether this host can instantiate a Wi-Fi Direct publisher.
    /// Used to gate optional `TYPE_PC (4)` exposure in Settings.
    #[must_use]
    pub fn supports_autonomous_go() -> bool {
        WiFiDirectAdvertisementPublisher::new().is_ok()
    }

    /// Starts an Autonomous GO with legacy SSID/passphrase so macOS `CoreWLAN`
    /// and HyperOS phones can connect cleanly without vendor drivers.
    fn start_go_winrt(&mut self, port: u16) -> Result<WifiP2pConfig, String> {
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

        let ssid = legacy
            .Ssid()
            .map(|s| s.to_string_lossy())
            .unwrap_or_default();
        let password = legacy
            .Passphrase()
            .and_then(|cred| cred.Password())
            .map(|p| p.to_string_lossy())
            .unwrap_or_default();

        publisher.Start().map_err(|e| {
            let msg =
                format!("启动 Wi-Fi Direct GO 失败（若已开启 Windows 移动热点请先关闭）：{e}");
            self.last_error = Some(msg.clone());
            msg
        })?;

        if let Ok(status) = publisher.Status()
            && status == WiFiDirectAdvertisementPublisherStatus::Aborted
        {
            let msg =
                "Wi-Fi Direct GO 启动中止（请检查无线开关或 Windows 移动热点冲突）".to_owned();
            self.last_error = Some(msg.clone());
            return Err(msg);
        }

        let cfg = WifiP2pConfig {
            ssid,
            password,
            kcp_config: Some(mc_proto::link_upgrade::KcpConfig {
                ip: String::new(),
                port: u32::from(port),
            }),
            ..WifiP2pConfig::default()
        };
        self.publisher = Some(publisher);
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
        if let Some(publisher) = self.publisher.take() {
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
