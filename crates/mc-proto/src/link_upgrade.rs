//! `MiConnectProto`-aligned `LogiConnUpgradeFrame` codec for out-of-band BLE -> Wi-Fi Direct P2P link upgrade.
//!
//! Message and field names mirror the descriptors observed in official
//! `XiaomiPCManager 6.0.2.47` (`micont_rtm.dll`):
//! `LogiConnServerQueryFrame`, `LogiConnServerAvailableFrame`,
//! `LogiConnClientIntroductionFrame`, `LogiConnClientIntroductionAckFrame`,
//! `WifiP2pConfig`, `BleGattConfig`, and `LogiConnP2pRolePairInfo`.

use crate::pb::{self, Encoder, PbError};

/// Physical medium bit for BLE (`MEDIUM_BLE`).
pub const MEDIUM_BLE: u32 = 1 << 1;
/// Physical medium bit for Wi-Fi Direct P2P (`MEDIUM_P2P = 32`).
pub const MEDIUM_P2P: u32 = 1 << 5;
/// Physical medium bit for primary LAN (`MEDIUM_LAN = 128`).
pub const MEDIUM_LAN: u32 = 1 << 7;
/// Physical medium bit for secondary LAN (`MEDIUM_LAN1 = 256`).
pub const MEDIUM_LAN1: u32 = 1 << 8;

/// Upgrade frame kind carried in `LogiConnUpgradeFrame`.
pub const FRAME_SERVER_AVAILABLE: u32 = 1;
/// Upgrade frame kind carried in `LogiConnUpgradeFrame`.
pub const FRAME_SERVER_QUERY: u32 = 2;
/// Upgrade frame kind carried in `LogiConnUpgradeFrame`.
pub const FRAME_CLIENT_INTRODUCTION: u32 = 3;
/// Upgrade frame kind carried in `LogiConnUpgradeFrame`.
pub const FRAME_CLIENT_INTRODUCTION_ACK: u32 = 4;
/// Upgrade frame kind querying peer P2P role pairs (`GO`/`GC`).
pub const FRAME_QUERY_P2P_ROLE_PAIR: u32 = 5;
/// Upgrade frame answering supported P2P role pairs.
pub const FRAME_AVAILABLE_P2P_ROLE_PAIR: u32 = 6;

/// `MiConnectProto.WifiP2pConfig` describing an Autonomous GO or legacy group.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct WifiP2pConfig {
    /// Legacy Wi-Fi Direct group SSID (e.g. `DIRECT-xx-...`).
    pub ssid: String,
    /// WPA2 passphrase for joining the GO.
    pub password: String,
    /// Group Owner MAC address (if advertised).
    pub server_mac_address: String,
    /// Static IPv4 address suggested for the client, if any.
    pub static_client_ipv4: String,
    /// Operating channel frequency in MHz (e.g. `5180` or `2412`).
    pub frequency_mhz: u32,
    /// Target TCP/UDP service port on the GO.
    pub port: u32,
}

impl WifiP2pConfig {
    /// Encodes this config as protobuf bytes.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut enc = Encoder::new();
        if !self.ssid.is_empty() {
            enc.bytes(1, self.ssid.as_bytes());
        }
        if !self.password.is_empty() {
            enc.bytes(2, self.password.as_bytes());
        }
        if !self.server_mac_address.is_empty() {
            enc.bytes(3, self.server_mac_address.as_bytes());
        }
        if !self.static_client_ipv4.is_empty() {
            enc.bytes(4, self.static_client_ipv4.as_bytes());
        }
        if self.frequency_mhz != 0 {
            enc.varint(5, u64::from(self.frequency_mhz));
        }
        if self.port != 0 {
            enc.varint(6, u64::from(self.port));
        }
        enc.into_vec()
    }

    /// Decodes a `WifiP2pConfig` from protobuf bytes.
    pub fn decode(bytes: &[u8]) -> Result<Self, PbError> {
        let fields = pb::decode(bytes)?;
        let mut cfg = Self::default();
        for field in fields {
            match (field.number, field.value) {
                (1, pb::Field::Bytes(v)) => cfg.ssid = String::from_utf8_lossy(&v).into_owned(),
                (2, pb::Field::Bytes(v)) => {
                    cfg.password = String::from_utf8_lossy(&v).into_owned();
                }
                (3, pb::Field::Bytes(v)) => {
                    cfg.server_mac_address = String::from_utf8_lossy(&v).into_owned();
                }
                (4, pb::Field::Bytes(v)) => {
                    cfg.static_client_ipv4 = String::from_utf8_lossy(&v).into_owned();
                }
                (5, pb::Field::Varint(v)) => {
                    cfg.frequency_mhz = u32::try_from(v).unwrap_or(0);
                }
                (6, pb::Field::Varint(v)) => cfg.port = u32::try_from(v).unwrap_or(0),
                _ => {}
            }
        }
        Ok(cfg)
    }
}

/// `MiConnectProto.BleGattConfig` describing an out-of-band BLE GATT control endpoint.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BleGattConfig {
    /// Peer BLE MAC or platform identifier.
    pub ble_address: String,
    /// GATT service UUID (`0000fcc0-36a2-11ea-8467-484d7e99a198`).
    pub service_uuid: String,
    /// Read/notify characteristic UUID (`00000001-09da-4bed-9652-f507366fcfc5`).
    pub characteristic_uuid_for_read: String,
    /// Write characteristic UUID (`00000002-09da-4bed-9652-f507366fcfc5`).
    pub characteristic_uuid_for_write: String,
}

impl BleGattConfig {
    /// Encodes this BLE GATT config as protobuf bytes.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut enc = Encoder::new();
        if !self.ble_address.is_empty() {
            enc.bytes(1, self.ble_address.as_bytes());
        }
        if !self.service_uuid.is_empty() {
            enc.bytes(2, self.service_uuid.as_bytes());
        }
        if !self.characteristic_uuid_for_read.is_empty() {
            enc.bytes(3, self.characteristic_uuid_for_read.as_bytes());
        }
        if !self.characteristic_uuid_for_write.is_empty() {
            enc.bytes(4, self.characteristic_uuid_for_write.as_bytes());
        }
        enc.into_vec()
    }

    /// Decodes a `BleGattConfig` from protobuf bytes.
    pub fn decode(bytes: &[u8]) -> Result<Self, PbError> {
        let fields = pb::decode(bytes)?;
        let mut cfg = Self::default();
        for field in fields {
            match (field.number, field.value) {
                (1, pb::Field::Bytes(v)) => {
                    cfg.ble_address = String::from_utf8_lossy(&v).into_owned();
                }
                (2, pb::Field::Bytes(v)) => {
                    cfg.service_uuid = String::from_utf8_lossy(&v).into_owned();
                }
                (3, pb::Field::Bytes(v)) => {
                    cfg.characteristic_uuid_for_read = String::from_utf8_lossy(&v).into_owned();
                }
                (4, pb::Field::Bytes(v)) => {
                    cfg.characteristic_uuid_for_write = String::from_utf8_lossy(&v).into_owned();
                }
                _ => {}
            }
        }
        Ok(cfg)
    }
}

/// `MiConnectProto.WifiCapabilites` summary stored as a compact bitmask.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct WifiCapabilities(u64);

impl WifiCapabilities {
    /// Bit flag: supports 5 GHz bands.
    pub const BAND_5GHZ: u64 = 1 << 0;
    /// Bit flag: supports concurrent Station + P2P Autonomous GO.
    pub const STA_GO_CONCURRENCY: u64 = 1 << 1;
    /// Bit flag: supports acting as P2P Group Owner.
    pub const ROLE_GO: u64 = 1 << 2;
    /// Bit flag: supports acting as P2P Group Client (or legacy Wi-Fi station join).
    pub const ROLE_GC: u64 = 1 << 3;

    /// Whether 5 GHz bands are supported.
    #[must_use]
    pub const fn supports_5ghz(self) -> bool {
        (self.0 & Self::BAND_5GHZ) != 0
    }

    /// Whether concurrent Station + P2P Autonomous GO is supported.
    #[must_use]
    pub const fn supports_sta_go_concurrency(self) -> bool {
        (self.0 & Self::STA_GO_CONCURRENCY) != 0
    }

    /// Whether acting as P2P Group Owner is supported.
    #[must_use]
    pub const fn supports_go(self) -> bool {
        (self.0 & Self::ROLE_GO) != 0
    }

    /// Whether acting as P2P Group Client is supported.
    #[must_use]
    pub const fn supports_gc(self) -> bool {
        (self.0 & Self::ROLE_GC) != 0
    }

    /// Encodes capabilities as a compact bitmask varint payload.
    #[must_use]
    pub const fn to_bits(self) -> u64 {
        self.0
    }

    /// Restores capabilities from a bitmask.
    #[must_use]
    pub const fn from_bits(bits: u64) -> Self {
        Self(bits)
    }
}

/// `MiConnectProto.LogiConnP2pRolePairInfo` describing a mutually feasible role pair.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct P2pRolePairInfo {
    /// Local role (`1` = GO, `2` = GC).
    pub local_role: u8,
    /// Peer role (`1` = GO, `2` = GC).
    pub peer_role: u8,
    /// Preference score (higher wins).
    pub priority: u8,
}

impl P2pRolePairInfo {
    /// Encodes a role pair into protobuf bytes.
    #[must_use]
    pub fn encode(self) -> Vec<u8> {
        let mut enc = Encoder::new();
        enc.varint(1, u64::from(self.local_role));
        enc.varint(2, u64::from(self.peer_role));
        enc.varint(3, u64::from(self.priority));
        enc.into_vec()
    }

    /// Decodes a role pair from protobuf bytes.
    pub fn decode(bytes: &[u8]) -> Result<Self, PbError> {
        let fields = pb::decode(bytes)?;
        let mut local_role = 0_u8;
        let mut peer_role = 0_u8;
        let mut priority = 0_u8;
        for field in fields {
            if let pb::Field::Varint(v) = field.value {
                match field.number {
                    1 => local_role = u8::try_from(v).unwrap_or(0),
                    2 => peer_role = u8::try_from(v).unwrap_or(0),
                    3 => priority = u8::try_from(v).unwrap_or(0),
                    _ => {}
                }
            }
        }
        Ok(Self {
            local_role,
            peer_role,
            priority,
        })
    }
}

/// `MiConnectProto.LogiConnUpgradeFrame` variants exchanged over BLE GATT or a primary link.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkUpgradeFrame {
    /// `LogiConnServerAvailableFrame` (kind = 1): GO/server publishes group credentials.
    ServerAvailable {
        /// Medium bitmask (`MEDIUM_P2P`, etc.).
        medium: u32,
        /// Optional Wi-Fi Direct group credentials.
        wifi_p2p: Option<WifiP2pConfig>,
        /// Optional BLE GATT control configuration.
        ble_gatt: Option<BleGattConfig>,
    },
    /// `LogiConnServerQueryFrame` (kind = 2): client requests P2P upgrade details.
    ServerQuery {
        /// Medium bitmask requested by the client.
        medium: u32,
        /// Client P2P MAC address, if available.
        p2p_mac_address: String,
        /// Client Wi-Fi capabilities.
        capabilities: WifiCapabilities,
    },
    /// `LogiConnClientIntroductionFrame` (kind = 3): client introduces itself after joining.
    ClientIntroduction {
        /// Client MAC address (`mac_addr`).
        mac_addr: String,
        /// Client short device id.
        device_id: String,
    },
    /// `LogiConnClientIntroductionAckFrame` (kind = 4): server acknowledges client upgrade.
    ClientIntroductionAck {
        /// Status code (`0` = accepted).
        status: i32,
    },
    /// `LogiConnQueryP2pRolePairFrame` (kind = 5): queries compatible `GO`/`GC` role pairs.
    QueryP2pRolePair {
        /// Local Wi-Fi capabilities.
        capabilities: WifiCapabilities,
    },
    /// `LogiConnAvailableP2pRolePairFrame` (kind = 6): answers compatible role pairs.
    AvailableP2pRolePair {
        /// Ordered list of supported role pairs.
        pairs: Vec<P2pRolePairInfo>,
    },
}

impl LinkUpgradeFrame {
    /// Encodes this frame as protobuf wire bytes.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut body = Encoder::new();
        let kind = match self {
            Self::ServerAvailable {
                medium,
                wifi_p2p,
                ble_gatt,
            } => {
                body.varint(1, u64::from(*medium));
                if let Some(cfg) = wifi_p2p {
                    body.bytes(2, &cfg.encode());
                }
                if let Some(cfg) = ble_gatt {
                    body.bytes(3, &cfg.encode());
                }
                FRAME_SERVER_AVAILABLE
            }
            Self::ServerQuery {
                medium,
                p2p_mac_address,
                capabilities,
            } => {
                body.varint(1, u64::from(*medium));
                if !p2p_mac_address.is_empty() {
                    body.bytes(2, p2p_mac_address.as_bytes());
                }
                body.varint(3, capabilities.to_bits());
                FRAME_SERVER_QUERY
            }
            Self::ClientIntroduction {
                mac_addr,
                device_id,
            } => {
                if !mac_addr.is_empty() {
                    body.bytes(1, mac_addr.as_bytes());
                }
                if !device_id.is_empty() {
                    body.bytes(2, device_id.as_bytes());
                }
                FRAME_CLIENT_INTRODUCTION
            }
            Self::ClientIntroductionAck { status } => {
                let raw = i64::from(*status);
                body.varint(1, raw.cast_unsigned());
                FRAME_CLIENT_INTRODUCTION_ACK
            }
            Self::QueryP2pRolePair { capabilities } => {
                body.varint(1, capabilities.to_bits());
                FRAME_QUERY_P2P_ROLE_PAIR
            }
            Self::AvailableP2pRolePair { pairs } => {
                for pair in pairs {
                    body.bytes(1, &pair.encode());
                }
                FRAME_AVAILABLE_P2P_ROLE_PAIR
            }
        };
        let mut outer = Encoder::new();
        outer.varint(1, u64::from(kind));
        outer.bytes(2, &body.into_vec());
        outer.into_vec()
    }

    /// Decodes a `LinkUpgradeFrame` from protobuf wire bytes.
    pub fn decode(bytes: &[u8]) -> Result<Self, PbError> {
        let fields = pb::decode(bytes)?;
        let kind = pb::varint(&fields, 1).unwrap_or(0);
        let payload = pb::bytes(&fields, 2).unwrap_or(&[]);
        let inner = pb::decode(payload)?;
        match u32::try_from(kind).unwrap_or(0) {
            FRAME_SERVER_AVAILABLE => {
                let medium = pb::varint(&inner, 1)
                    .and_then(|v| u32::try_from(v).ok())
                    .unwrap_or(MEDIUM_P2P);
                let wifi_p2p = pb::bytes(&inner, 2)
                    .map(WifiP2pConfig::decode)
                    .transpose()?;
                let ble_gatt = pb::bytes(&inner, 3)
                    .map(BleGattConfig::decode)
                    .transpose()?;
                Ok(Self::ServerAvailable {
                    medium,
                    wifi_p2p,
                    ble_gatt,
                })
            }
            FRAME_SERVER_QUERY => Ok(Self::ServerQuery {
                medium: pb::varint(&inner, 1)
                    .and_then(|v| u32::try_from(v).ok())
                    .unwrap_or(MEDIUM_P2P),
                p2p_mac_address: pb::bytes(&inner, 2)
                    .map_or_else(String::new, |v| String::from_utf8_lossy(v).into_owned()),
                capabilities: WifiCapabilities::from_bits(pb::varint(&inner, 3).unwrap_or(0)),
            }),
            FRAME_CLIENT_INTRODUCTION => Ok(Self::ClientIntroduction {
                mac_addr: pb::bytes(&inner, 1)
                    .map_or_else(String::new, |v| String::from_utf8_lossy(v).into_owned()),
                device_id: pb::bytes(&inner, 2)
                    .map_or_else(String::new, |v| String::from_utf8_lossy(v).into_owned()),
            }),
            FRAME_CLIENT_INTRODUCTION_ACK => {
                let raw = pb::varint(&inner, 1).unwrap_or(0);
                #[allow(clippy::cast_possible_truncation, clippy::cast_possible_wrap)]
                let status = raw as i32;
                Ok(Self::ClientIntroductionAck { status })
            }
            FRAME_QUERY_P2P_ROLE_PAIR => Ok(Self::QueryP2pRolePair {
                capabilities: WifiCapabilities::from_bits(pb::varint(&inner, 1).unwrap_or(0)),
            }),
            FRAME_AVAILABLE_P2P_ROLE_PAIR => {
                let mut pairs = Vec::new();
                for field in inner {
                    if field.number == 1
                        && let pb::Field::Bytes(v) = field.value
                    {
                        pairs.push(P2pRolePairInfo::decode(&v)?);
                    }
                }
                Ok(Self::AvailableP2pRolePair { pairs })
            }
            _ => Err(PbError::Truncated),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_all_link_upgrade_frames() {
        let frames = vec![
            LinkUpgradeFrame::ServerAvailable {
                medium: MEDIUM_P2P,
                wifi_p2p: Some(WifiP2pConfig {
                    ssid: "DIRECT-ML-Test".to_owned(),
                    password: "test-passphrase-123".to_owned(),
                    server_mac_address: "AA:BB:CC:DD:EE:FF".to_owned(),
                    static_client_ipv4: "192.168.49.2".to_owned(),
                    frequency_mhz: 5180,
                    port: 37_977,
                }),
                ble_gatt: Some(BleGattConfig {
                    ble_address: "11:22:33:44:55:66".to_owned(),
                    service_uuid: "0000fcc0-36a2-11ea-8467-484d7e99a198".to_owned(),
                    characteristic_uuid_for_read: "00000001-09da-4bed-9652-f507366fcfc5".to_owned(),
                    characteristic_uuid_for_write: "00000002-09da-4bed-9652-f507366fcfc5"
                        .to_owned(),
                }),
            },
            LinkUpgradeFrame::ServerQuery {
                medium: MEDIUM_P2P,
                p2p_mac_address: "02:11:22:33:44:55".to_owned(),
                capabilities: WifiCapabilities::from_bits(
                    WifiCapabilities::BAND_5GHZ
                        | WifiCapabilities::STA_GO_CONCURRENCY
                        | WifiCapabilities::ROLE_GO
                        | WifiCapabilities::ROLE_GC,
                ),
            },
            LinkUpgradeFrame::ClientIntroduction {
                mac_addr: "02:AA:BB:CC:DD:EE".to_owned(),
                device_id: "28DD5FF0".to_owned(),
            },
            LinkUpgradeFrame::ClientIntroductionAck { status: 0 },
            LinkUpgradeFrame::QueryP2pRolePair {
                capabilities: WifiCapabilities::from_bits(WifiCapabilities::ROLE_GC),
            },
            LinkUpgradeFrame::AvailableP2pRolePair {
                pairs: vec![P2pRolePairInfo {
                    local_role: 2,
                    peer_role: 1,
                    priority: 100,
                }],
            },
        ];

        for frame in frames {
            let encoded = frame.encode();
            let decoded = LinkUpgradeFrame::decode(&encoded).expect("decode link upgrade frame");
            assert_eq!(decoded, frame);
        }
    }
}
