//! LAN-first Wi-Fi Direct P2P upgrade policy, backend trait, and coordinator.
//!
//! Enforces the strict project rule:
//! - Whenever direct LAN UDP/KCP connectivity works, **never** start Wi-Fi Direct
//!   P2P or switch the host's Wi-Fi network.
//! - Only trigger BLE control-channel + Wi-Fi Direct P2P upgrade when devices are
//!   on different networks / subnets OR behind Wi-Fi AP isolation (LAN probe
//!   unreachable/timed out) **and** mutual Bluetooth discovery succeeded.
//! - Sole documented exception: Windows user explicitly opted into `TYPE_PC (4)`
//!   and an inbound phone transfer returned `MISHARE_P2P_CONFLICT (36018)`.

use serde::{Deserialize, Serialize};

use mc_core::peers::PeerLinkMedium;
use mc_proto::link_upgrade::{
    ClientIntroductionFrame, ConnectMediumServerConfig, ConnectMediumServerDetail,
    LinkUpgradeFrame, MEDIUM_P2P, ServerAvailableFrame, WifiCapabilities, WifiP2pConfig,
};

/// Supported local Wi-Fi Direct / P2P role capability.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum P2pLocalRole {
    /// No Wi-Fi Direct / P2P capability available.
    Unavailable,
    /// Can join a peer GO as Group Client (e.g. macOS `CoreWLAN`).
    ClientOnly,
    /// Can host an Autonomous GO or act as GC (e.g. Windows `WinRT`).
    GoAndClient,
}

/// Inputs evaluated by [`P2pUpgradePolicy`] before initiating any P2P link upgrade.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct P2pUpgradeInput {
    /// Whether direct LAN UDP/KCP `Hello` succeeded without AP isolation.
    pub lan_reachable: bool,
    /// Whether the peer appears on a different subnet or timed out behind AP isolation.
    pub cross_subnet_or_ap_isolated: bool,
    /// Whether mutual Bluetooth LE discovery (`FC66` or GATT `0xFCC0`) succeeded.
    pub ble_discovered: bool,
    /// Local advertised Lyra `device_type` (e.g. `21`, `14`, or opt-in `4`).
    pub local_device_type: u8,
    /// Optional `LOGI_CONN_DISCONNECT` close reason code (e.g. `Some(36_018)`).
    #[serde(default)]
    pub disconnect_reason_code: Option<u32>,
    /// Local host Wi-Fi Direct / P2P role capability.
    pub local_role: P2pLocalRole,
}

/// Decision returned by [`P2pUpgradePolicy::evaluate`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct P2pUpgradeDecision {
    /// Whether BLE-coordinated Wi-Fi Direct P2P upgrade is permitted.
    pub should_upgrade: bool,
    /// Human-readable reason code (`stay_on_lan`, `cross_lan_ble_p2p`, `pc4_conflict_36018`, etc.).
    pub reason: P2pDecisionReason,
    /// Preferred link medium badge to surface if the decision is applied.
    pub target_medium: PeerLinkMedium,
}

/// Machine-readable reason for a [`P2pUpgradeDecision`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum P2pDecisionReason {
    /// Direct LAN works; stay on LAN with zero P2P startup or Wi-Fi switching.
    StayOnLan,
    /// Host lacks Wi-Fi Direct / P2P capability.
    P2pUnavailable,
    /// LAN failed, but Bluetooth mutual discovery has not succeeded.
    MissingBleDiscovery,
    /// Cross-subnet or AP-isolated LAN with mutual BLE discovery authorizes P2P upgrade.
    CrossLanOrApIsolatedWithBle,
    /// Explicit Windows `TYPE_PC (4)` opt-in hit `HyperOS` `MISHARE_P2P_CONFLICT (36018)`.
    Pc4Conflict36018,
}

/// Stateless policy enforcing LAN-first Wi-Fi Direct P2P gating across Windows & macOS.
pub struct P2pUpgradePolicy;

impl P2pUpgradePolicy {
    /// Evaluates whether BLE + Wi-Fi Direct P2P link upgrade is allowed.
    #[must_use]
    pub const fn evaluate(input: &P2pUpgradeInput) -> P2pUpgradeDecision {
        // Explicit documented exception: Windows TYPE_PC (4) inbound MiShare conflict.
        if input.local_device_type == 4
            && matches!(input.disconnect_reason_code, Some(36_018))
            && matches!(input.local_role, P2pLocalRole::GoAndClient)
        {
            return P2pUpgradeDecision {
                should_upgrade: true,
                reason: P2pDecisionReason::Pc4Conflict36018,
                target_medium: PeerLinkMedium::P2pDirect,
            };
        }

        // Core user rule: if LAN works, NEVER trigger Wi-Fi Direct P2P.
        if input.lan_reachable {
            return P2pUpgradeDecision {
                should_upgrade: false,
                reason: P2pDecisionReason::StayOnLan,
                target_medium: PeerLinkMedium::Lan,
            };
        }

        if !input.cross_subnet_or_ap_isolated {
            return P2pUpgradeDecision {
                should_upgrade: false,
                reason: P2pDecisionReason::StayOnLan,
                target_medium: PeerLinkMedium::Lan,
            };
        }

        if !input.ble_discovered {
            return P2pUpgradeDecision {
                should_upgrade: false,
                reason: P2pDecisionReason::MissingBleDiscovery,
                target_medium: PeerLinkMedium::Unknown,
            };
        }

        if matches!(input.local_role, P2pLocalRole::Unavailable) {
            return P2pUpgradeDecision {
                should_upgrade: false,
                reason: P2pDecisionReason::P2pUnavailable,
                target_medium: PeerLinkMedium::Ble,
            };
        }

        P2pUpgradeDecision {
            should_upgrade: true,
            reason: P2pDecisionReason::CrossLanOrApIsolatedWithBle,
            target_medium: PeerLinkMedium::P2pDirect,
        }
    }
}

/// Current state of a platform P2P backend.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum P2pBackendStatus {
    /// Idle (not hosting or joining any Wi-Fi Direct group).
    Idle,
    /// Hosting an Autonomous Group Owner with the given credentials.
    GroupOwnerActive(WifiP2pConfig),
    /// Connected as a Group Client / station to the peer's GO.
    ClientConnected {
        /// SSID joined.
        ssid: String,
    },
    /// Unavailable on this hardware or blocked by OS conflict (e.g. Mobile Hotspot).
    Unavailable {
        /// Explanation shown to the user.
        reason: String,
    },
}

/// Platform abstraction implemented by Windows `WinRT` Wi-Fi Direct and macOS `CoreWLAN` GC.
pub trait P2pBackend {
    /// Returns local Wi-Fi Direct / P2P capabilities.
    fn capabilities(&self) -> WifiCapabilities;

    /// Starts an Autonomous Group Owner (Windows) or returns an error when unsupported (macOS).
    fn start_go(&mut self, port: u16) -> Result<WifiP2pConfig, String>;

    /// Stops an active Autonomous Group Owner.
    fn stop_go(&mut self);

    /// Joins a remote peer's Wi-Fi Direct GO using `config`.
    fn join_group(&mut self, config: &WifiP2pConfig) -> Result<(), String>;

    /// Leaves any joined group and restores prior Wi-Fi if needed.
    fn leave_group(&mut self);

    /// Current backend status.
    fn status(&self) -> P2pBackendStatus;
}

/// Coordinates policy-gated `LinkUpgradeFrame` exchanges against a [`P2pBackend`].
pub struct P2pUpgradeCoordinator<B> {
    backend: B,
    active_medium: PeerLinkMedium,
}

impl<B: P2pBackend> P2pUpgradeCoordinator<B> {
    /// Creates a new coordinator wrapping `backend`.
    #[must_use]
    pub const fn new(backend: B) -> Self {
        Self {
            backend,
            active_medium: PeerLinkMedium::Lan,
        }
    }

    /// Returns the currently active link medium.
    #[must_use]
    pub const fn active_medium(&self) -> PeerLinkMedium {
        self.active_medium
    }

    /// Handles an inbound `ServerQuery` frame only if [`P2pUpgradePolicy`] permits upgrade.
    pub fn handle_server_query(
        &mut self,
        input: &P2pUpgradeInput,
        service_port: u16,
    ) -> Result<Option<LinkUpgradeFrame>, String> {
        let decision = P2pUpgradePolicy::evaluate(input);
        if !decision.should_upgrade {
            return Ok(None);
        }
        let cfg = self.backend.start_go(service_port)?;
        self.active_medium = PeerLinkMedium::P2pDirect;
        Ok(Some(LinkUpgradeFrame::ServerAvailable(
            ServerAvailableFrame {
                server_config: Some(ConnectMediumServerConfig {
                    medium_type: MEDIUM_P2P,
                    detail: Some(ConnectMediumServerDetail::WifiP2p(cfg)),
                }),
                available: true,
                extra_data: Vec::new(),
                status: 0,
                available_p2p_role_pair: None,
            },
        )))
    }

    /// Handles an inbound `ServerAvailable` frame and joins the peer GO when authorized.
    pub fn handle_server_available(
        &mut self,
        input: &P2pUpgradeInput,
        frame: &LinkUpgradeFrame,
    ) -> Result<Option<LinkUpgradeFrame>, String> {
        let decision = P2pUpgradePolicy::evaluate(input);
        if !decision.should_upgrade {
            return Ok(None);
        }
        let LinkUpgradeFrame::ServerAvailable(avail) = frame else {
            return Err("expected ServerAvailable frame".to_owned());
        };
        let Some(cfg) = avail.wifi_p2p() else {
            return Err("ServerAvailable frame lacked WifiP2pConfig".to_owned());
        };
        self.backend.join_group(cfg)?;
        self.active_medium = PeerLinkMedium::P2pDirect;
        Ok(Some(LinkUpgradeFrame::ClientIntroduction(
            ClientIntroductionFrame::default(),
        )))
    }

    /// Tears down any active P2P group and returns to idle LAN mode.
    pub fn reset(&mut self) {
        self.backend.leave_group();
        self.backend.stop_go();
        self.active_medium = PeerLinkMedium::Lan;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct MockP2p {
        caps: WifiCapabilities,
        go_active: Option<WifiP2pConfig>,
        joined: Option<String>,
    }

    impl P2pBackend for MockP2p {
        fn capabilities(&self) -> WifiCapabilities {
            self.caps
        }
        fn start_go(&mut self, port: u16) -> Result<WifiP2pConfig, String> {
            let cfg = WifiP2pConfig {
                ssid: "DIRECT-MCL-TEST".to_owned(),
                password: "mock-password-123".to_owned(),
                frequency_mhz: 5180,
                kcp_config: Some(mc_proto::link_upgrade::KcpConfig {
                    ip: "192.168.49.1".to_owned(),
                    port: u32::from(port),
                }),
                static_client_ipv4: "192.168.49.2".to_owned(),
                server_mac_address: "02:00:00:00:00:01".to_owned(),
                ..WifiP2pConfig::default()
            };
            self.go_active = Some(cfg.clone());
            Ok(cfg)
        }
        fn stop_go(&mut self) {
            self.go_active = None;
        }
        fn join_group(&mut self, config: &WifiP2pConfig) -> Result<(), String> {
            self.joined = Some(config.ssid.clone());
            Ok(())
        }
        fn leave_group(&mut self) {
            self.joined = None;
        }
        fn status(&self) -> P2pBackendStatus {
            if let Some(cfg) = &self.go_active {
                P2pBackendStatus::GroupOwnerActive(cfg.clone())
            } else if let Some(ssid) = &self.joined {
                P2pBackendStatus::ClientConnected { ssid: ssid.clone() }
            } else {
                P2pBackendStatus::Idle
            }
        }
    }

    #[test]
    fn same_lan_reachable_peer_never_triggers_p2p_even_when_ble_discovered() {
        let decision = P2pUpgradePolicy::evaluate(&P2pUpgradeInput {
            lan_reachable: true,
            cross_subnet_or_ap_isolated: false,
            ble_discovered: true,
            local_device_type: 21,
            disconnect_reason_code: None,
            local_role: P2pLocalRole::GoAndClient,
        });
        assert!(!decision.should_upgrade);
        assert_eq!(decision.reason, P2pDecisionReason::StayOnLan);
        assert_eq!(decision.target_medium, PeerLinkMedium::Lan);
    }

    #[test]
    fn cross_lan_or_ap_isolated_requires_ble_discovery_to_upgrade() {
        let no_ble = P2pUpgradePolicy::evaluate(&P2pUpgradeInput {
            lan_reachable: false,
            cross_subnet_or_ap_isolated: true,
            ble_discovered: false,
            local_device_type: 14,
            disconnect_reason_code: None,
            local_role: P2pLocalRole::ClientOnly,
        });
        assert!(!no_ble.should_upgrade);
        assert_eq!(no_ble.reason, P2pDecisionReason::MissingBleDiscovery);

        let with_ble = P2pUpgradePolicy::evaluate(&P2pUpgradeInput {
            lan_reachable: false,
            cross_subnet_or_ap_isolated: true,
            ble_discovered: true,
            local_device_type: 14,
            disconnect_reason_code: None,
            local_role: P2pLocalRole::ClientOnly,
        });
        assert!(with_ble.should_upgrade);
        assert_eq!(
            with_ble.reason,
            P2pDecisionReason::CrossLanOrApIsolatedWithBle
        );
        assert_eq!(with_ble.target_medium, PeerLinkMedium::P2pDirect);
    }

    #[test]
    fn coordinator_negotiates_go_and_gc_only_when_policy_authorizes() {
        let caps = WifiCapabilities::from_bits(
            WifiCapabilities::BAND_5GHZ
                | WifiCapabilities::STA_GO_CONCURRENCY
                | WifiCapabilities::ROLE_GO
                | WifiCapabilities::ROLE_GC,
        );
        let mut go = P2pUpgradeCoordinator::new(MockP2p {
            caps,
            go_active: None,
            joined: None,
        });
        let lan_ok = P2pUpgradeInput {
            lan_reachable: true,
            cross_subnet_or_ap_isolated: false,
            ble_discovered: true,
            local_device_type: 21,
            disconnect_reason_code: None,
            local_role: P2pLocalRole::GoAndClient,
        };
        assert_eq!(go.handle_server_query(&lan_ok, 37_977).unwrap(), None);

        let isolated = P2pUpgradeInput {
            lan_reachable: false,
            cross_subnet_or_ap_isolated: true,
            ble_discovered: true,
            local_device_type: 21,
            disconnect_reason_code: None,
            local_role: P2pLocalRole::GoAndClient,
        };
        let avail = go
            .handle_server_query(&isolated, 37_977)
            .unwrap()
            .expect("upgrade authorized");
        assert_eq!(go.active_medium(), PeerLinkMedium::P2pDirect);

        let mut gc = P2pUpgradeCoordinator::new(MockP2p {
            caps,
            go_active: None,
            joined: None,
        });
        let intro = gc
            .handle_server_available(&isolated, &avail)
            .unwrap()
            .expect("gc joined");
        assert!(matches!(intro, LinkUpgradeFrame::ClientIntroduction(_)));
        assert_eq!(gc.active_medium(), PeerLinkMedium::P2pDirect);
        gc.reset();
        assert_eq!(gc.active_medium(), PeerLinkMedium::Lan);
    }
}
