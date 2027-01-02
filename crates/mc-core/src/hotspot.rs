//! Cross-platform state machine for experimental phone cellular hotspot sharing
//! (`com.xiaomi.bluetooth:LyraAccountApService` / `NetCollab`).
//!
//! Ground-truth lifecycle aligns with `XiaomiPCManager 6.0.2.47`
//! (`NCLyraManager` / `NetCollabStatus`):
//! `Idle -> Probing -> RequestingHotspot -> PasswordGot -> JoiningWifi -> Connected -> Disconnecting -> Restoring`.
//! Enforces a 30-second timeout rollback, immediate abort when Bluetooth turns
//! off, and Ethernet coexistence awareness so wired hosts never drop LAN.

use serde::{Deserialize, Serialize};

/// Default timeout (seconds) matching official `NetCollab` hotspot negotiation.
pub const HOTSPOT_REQUEST_TIMEOUT_SECS: u64 = 30;

/// States of [`PhoneHotspotStateMachine`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HotspotState {
    /// No hotspot request in progress.
    Idle,
    /// Checking peer `LyraAccountApService` availability & phone cellular status.
    Probing,
    /// Sent `RequestStartHotspot` over BLE/Lyra and awaiting `OnHotspotSuccess`.
    RequestingHotspot,
    /// Received hotspot credentials (stored transiently, never logged verbatim).
    PasswordGot {
        /// Whether the host had Ethernet active (non-disruptive coexistence).
        ethernet_active: bool,
    },
    /// OS Wi-Fi API is joining the phone `SoftAP`.
    JoiningWifi,
    /// Joined the phone `SoftAP` and using cellular Internet.
    Connected {
        /// Previous Wi-Fi SSID to restore when disconnecting (`None` if none/Ethernet).
        previous_ssid: Option<String>,
    },
    /// Disconnecting from the phone `SoftAP`.
    Disconnecting,
    /// Restoring the previously connected Wi-Fi network.
    Restoring {
        /// Target Wi-Fi SSID being restored.
        previous_ssid: String,
    },
    /// Terminal error state until reset or retry.
    Failed {
        /// Human-readable error message.
        reason: String,
    },
}

/// Inputs driving [`PhoneHotspotStateMachine`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HotspotEvent {
    /// User initiated hotspot request (captures Ethernet & prior Wi-Fi state).
    StartRequest {
        /// Whether Bluetooth radio is currently powered on.
        bluetooth_on: bool,
        /// Whether a wired Ethernet default route is active.
        ethernet_active: bool,
        /// Currently associated Wi-Fi SSID before switching.
        previous_ssid: Option<String>,
    },
    /// Peer reported `LyraAccountApService` is available with cellular data ready.
    PeerReady,
    /// Received `OnHotspotSuccess` credentials (SSID/PSK kept outside the state machine log).
    CredentialsReceived,
    /// OS Wi-Fi join started.
    WifiJoinStarted,
    /// OS Wi-Fi join succeeded.
    WifiConnected,
    /// User requested disconnect.
    DisconnectRequested,
    /// OS Wi-Fi restored prior SSID (or finished disconnecting with no prior SSID).
    Restored,
    /// Bluetooth was turned off; immediately cancels in-flight hotspot requests.
    BluetoothDisabled,
    /// Negotiation or join exceeded [`HOTSPOT_REQUEST_TIMEOUT_SECS`].
    TimedOut,
    /// Operation failed with a sanitized error description.
    Error(String),
}

/// Deterministic hotspot connection state machine shared by Windows & macOS.
#[derive(Debug, Clone)]
pub struct PhoneHotspotStateMachine {
    state: HotspotState,
    ethernet_active: bool,
    previous_ssid: Option<String>,
}

impl Default for PhoneHotspotStateMachine {
    fn default() -> Self {
        Self::new()
    }
}

impl PhoneHotspotStateMachine {
    /// Creates an idle hotspot state machine.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            state: HotspotState::Idle,
            ethernet_active: false,
            previous_ssid: None,
        }
    }

    /// Current state.
    #[must_use]
    pub const fn state(&self) -> &HotspotState {
        &self.state
    }

    /// Whether a previously saved Wi-Fi SSID should be restored on teardown.
    #[must_use]
    pub fn should_restore_previous_wifi(&self) -> bool {
        !self.ethernet_active && self.previous_ssid.is_some()
    }

    /// Advances the state machine in response to `event` and returns the new state.
    pub fn apply(&mut self, event: HotspotEvent) -> &HotspotState {
        match event {
            HotspotEvent::BluetoothDisabled => {
                if !matches!(
                    self.state,
                    HotspotState::Idle | HotspotState::Connected { .. }
                ) {
                    self.state = HotspotState::Failed {
                        reason: "蓝牙已关闭，已取消热点连接".to_owned(),
                    };
                }
            }
            HotspotEvent::TimedOut => {
                if matches!(
                    self.state,
                    HotspotState::Probing
                        | HotspotState::RequestingHotspot
                        | HotspotState::PasswordGot { .. }
                        | HotspotState::JoiningWifi
                ) {
                    self.state = self.rollback_state("热点连接超时（30s）");
                }
            }
            HotspotEvent::Error(reason) => {
                self.state = self.rollback_state(&reason);
            }
            HotspotEvent::StartRequest {
                bluetooth_on,
                ethernet_active,
                previous_ssid,
            } => {
                if bluetooth_on {
                    self.ethernet_active = ethernet_active;
                    self.previous_ssid = previous_ssid;
                    self.state = HotspotState::Probing;
                } else {
                    self.state = HotspotState::Failed {
                        reason: "请先开启蓝牙后再请求手机热点".to_owned(),
                    };
                }
            }
            HotspotEvent::PeerReady if matches!(self.state, HotspotState::Probing) => {
                self.state = HotspotState::RequestingHotspot;
            }
            HotspotEvent::CredentialsReceived
                if matches!(self.state, HotspotState::RequestingHotspot) =>
            {
                self.state = HotspotState::PasswordGot {
                    ethernet_active: self.ethernet_active,
                };
            }
            HotspotEvent::WifiJoinStarted
                if matches!(self.state, HotspotState::PasswordGot { .. }) =>
            {
                self.state = HotspotState::JoiningWifi;
            }
            HotspotEvent::WifiConnected if matches!(self.state, HotspotState::JoiningWifi) => {
                self.state = HotspotState::Connected {
                    previous_ssid: self.previous_ssid.clone(),
                };
            }
            HotspotEvent::DisconnectRequested => {
                if matches!(self.state, HotspotState::Connected { .. }) {
                    self.state = HotspotState::Disconnecting;
                } else if let Some(ssid) =
                    self.previous_ssid.clone().filter(|_| !self.ethernet_active)
                {
                    self.state = HotspotState::Restoring {
                        previous_ssid: ssid,
                    };
                } else {
                    self.state = HotspotState::Idle;
                }
            }
            HotspotEvent::Restored => {
                self.previous_ssid = None;
                self.state = HotspotState::Idle;
            }
            _ => {}
        }
        &self.state
    }

    fn rollback_state(&self, reason: &str) -> HotspotState {
        if !self.ethernet_active
            && let Some(ssid) = self.previous_ssid.clone()
        {
            return HotspotState::Restoring {
                previous_ssid: ssid,
            };
        }
        HotspotState::Failed {
            reason: reason.to_owned(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn full_wifi_only_lifecycle_remembers_and_restores_previous_ssid() {
        let mut sm = PhoneHotspotStateMachine::new();
        sm.apply(HotspotEvent::StartRequest {
            bluetooth_on: true,
            ethernet_active: false,
            previous_ssid: Some("HomeWiFi".to_owned()),
        });
        assert_eq!(*sm.state(), HotspotState::Probing);
        sm.apply(HotspotEvent::PeerReady);
        assert_eq!(*sm.state(), HotspotState::RequestingHotspot);
        sm.apply(HotspotEvent::CredentialsReceived);
        assert_eq!(
            *sm.state(),
            HotspotState::PasswordGot {
                ethernet_active: false
            }
        );
        sm.apply(HotspotEvent::WifiJoinStarted);
        sm.apply(HotspotEvent::WifiConnected);
        assert_eq!(
            *sm.state(),
            HotspotState::Connected {
                previous_ssid: Some("HomeWiFi".to_owned())
            }
        );
        assert!(sm.should_restore_previous_wifi());
        sm.apply(HotspotEvent::DisconnectRequested);
        assert_eq!(*sm.state(), HotspotState::Disconnecting);
        sm.apply(HotspotEvent::Restored);
        assert_eq!(*sm.state(), HotspotState::Idle);
    }

    #[test]
    fn bluetooth_off_and_timeout_abort_cleanly() {
        let mut sm = PhoneHotspotStateMachine::new();
        sm.apply(HotspotEvent::StartRequest {
            bluetooth_on: false,
            ethernet_active: false,
            previous_ssid: None,
        });
        assert!(matches!(sm.state(), HotspotState::Failed { .. }));

        sm.apply(HotspotEvent::StartRequest {
            bluetooth_on: true,
            ethernet_active: false,
            previous_ssid: Some("OfficeWiFi".to_owned()),
        });
        sm.apply(HotspotEvent::TimedOut);
        assert_eq!(
            *sm.state(),
            HotspotState::Restoring {
                previous_ssid: "OfficeWiFi".to_owned()
            }
        );
    }
}
