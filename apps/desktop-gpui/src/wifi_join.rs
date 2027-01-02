//! Experimental Windows Wi-Fi hotspot join/restore skeleton (Phase 4).
//!
//! Hidden behind an experimental configuration flag and never exposed in the
//! default UI until live `LyraAccountApService` payload bytes are captured on
//! a physical Xiaomi phone. Uses WinRT `Windows.Devices.WiFi.WiFiAdapter` and
//! `mc_core::hotspot::PhoneHotspotStateMachine` for deterministic lifecycle
//! and 30-second timeout rollback.

use mc_core::hotspot::{HotspotEvent, HotspotState, PhoneHotspotStateMachine};

/// Experimental controller bridging `PhoneHotspotStateMachine` to WinRT Wi-Fi APIs.
#[allow(dead_code)]
pub struct ExperimentalWifiJoin {
    machine: PhoneHotspotStateMachine,
}

#[allow(dead_code)]
impl ExperimentalWifiJoin {
    /// Creates an idle experimental hotspot join controller.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            machine: PhoneHotspotStateMachine::new(),
        }
    }

    /// Current shared hotspot state.
    #[must_use]
    pub const fn state(&self) -> &HotspotState {
        self.machine.state()
    }

    /// Probes whether any WinRT Wi-Fi adapter is available on this host.
    #[must_use]
    pub fn has_wifi_adapter() -> bool {
        #[cfg(windows)]
        {
            use windows::Devices::WiFi::WiFiAdapter;
            WiFiAdapter::FindAllAdaptersAsync()
                .and_then(|op| op.join())
                .is_ok_and(|list| list.Size().unwrap_or(0) > 0)
        }
        #[cfg(not(windows))]
        {
            false
        }
    }

    /// Advances the state machine after receiving an event.
    pub fn apply(&mut self, event: HotspotEvent) -> &HotspotState {
        self.machine.apply(event)
    }
}

impl Default for ExperimentalWifiJoin {
    fn default() -> Self {
        Self::new()
    }
}
