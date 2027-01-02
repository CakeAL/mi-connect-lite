//! `MiConnectProto`-aligned `LogiConnUpgradeFrame` codec for out-of-band BLE -> Wi-Fi Direct P2P link upgrade.
//!
//! Field numbers, wire types, and oneof slots are verified against official
//! `XiaomiPCManager 6.0.2.47` (`micont_rtm.dll` v6.0.456.10.0905164)
//! `_InternalParse` / `_InternalSerialize`:
//! - `LogiConnInnerFrame` carries `LogiConnUpgradeFrame` in field `8` (tag `0x42`).
//! - `LogiConnUpgradeFrame` carries `frame_type` in field `1` (varint) and a
//!   `oneof` payload in fields `2..=5`:
//!   - `2` (`0x12`): `LogiConnServerAvailableFrame`
//!   - `3` (`0x1A`): `LogiConnServerQueryFrame`
//!   - `4` (`0x22`): `LogiConnClientIntroductionFrame`
//!   - `5` (`0x2A`): `LogiConnClientIntroductionAckFrame`
//! - `WifiCapabilites` field `1` is wire type `5` (`fixed32`, tag `0x0D`).

use crate::pb::{self, Encoder, PbError};

/// Physical medium bit for BLE (`MEDIUM_BLE`).
pub const MEDIUM_BLE: u32 = 1 << 1;
/// Physical medium bit for Wi-Fi Direct P2P (`MEDIUM_P2P = 32`).
pub const MEDIUM_P2P: u32 = 1 << 5;
/// Physical medium bit for primary LAN (`MEDIUM_LAN = 128`).
pub const MEDIUM_LAN: u32 = 1 << 7;
/// Physical medium bit for secondary LAN (`MEDIUM_LAN1 = 256`).
pub const MEDIUM_LAN1: u32 = 1 << 8;

/// Upgrade frame type value for `LogiConnServerAvailableFrame` (field `2`, tag `0x12`).
pub const FRAME_SERVER_AVAILABLE: u32 = 1;
/// Upgrade frame type value for `LogiConnServerQueryFrame` (field `3`, tag `0x1A`).
pub const FRAME_SERVER_QUERY: u32 = 2;
/// Upgrade frame type value for `LogiConnClientIntroductionFrame` (field `4`, tag `0x22`).
pub const FRAME_CLIENT_INTRODUCTION: u32 = 3;
/// Upgrade frame type value for `LogiConnClientIntroductionAckFrame` (field `5`, tag `0x2A`).
pub const FRAME_CLIENT_INTRODUCTION_ACK: u32 = 4;

/// `MiConnectProto.KcpConfig` (`f1` = `ip`, `f2` = `port`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct KcpConfig {
    /// Target IPv4/IPv6 address on the upgraded link.
    pub ip: String,
    /// Target UDP/KCP port.
    pub port: u32,
}

impl KcpConfig {
    /// Encodes this config as protobuf bytes.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut enc = Encoder::new();
        if !self.ip.is_empty() {
            enc.text(1, &self.ip);
        }
        if self.port != 0 {
            enc.varint(2, u64::from(self.port));
        }
        enc.into_vec()
    }

    /// Decodes a `KcpConfig` from protobuf bytes.
    pub fn decode(bytes: &[u8]) -> Result<Self, PbError> {
        let fields = pb::decode(bytes)?;
        let mut cfg = Self::default();
        for field in fields {
            match (field.number, field.value) {
                (1, pb::Field::Bytes(v)) => cfg.ip = String::from_utf8_lossy(&v).into_owned(),
                (2, pb::Field::Varint(v)) => cfg.port = u32::try_from(v).unwrap_or(0),
                _ => {}
            }
        }
        Ok(cfg)
    }
}

/// `MiConnectProto.WifiCapabilites` (`f1` = `fixed32`, wire tag `0x0D`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct WifiCapabilities(u32);

impl WifiCapabilities {
    /// Bit flag: supports 5 GHz bands.
    pub const BAND_5GHZ: u32 = 1 << 0;
    /// Bit flag: supports concurrent Station + P2P Autonomous GO.
    pub const STA_GO_CONCURRENCY: u32 = 1 << 1;
    /// Bit flag: supports acting as P2P Group Owner.
    pub const ROLE_GO: u32 = 1 << 2;
    /// Bit flag: supports acting as P2P Group Client (or legacy Wi-Fi station join).
    pub const ROLE_GC: u32 = 1 << 3;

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

    /// Returns the raw 32-bit capability mask.
    #[must_use]
    pub const fn to_bits(self) -> u32 {
        self.0
    }

    /// Restores capabilities from a raw 32-bit mask.
    #[must_use]
    pub const fn from_bits(bits: u32) -> Self {
        Self(bits)
    }

    /// Encodes capabilities as `WifiCapabilites` protobuf bytes (field `1` `fixed32`, tag `0x0D`).
    #[must_use]
    pub fn encode(self) -> Vec<u8> {
        let mut enc = Encoder::new();
        if self.0 != 0 {
            enc.fixed32(1, self.0);
        }
        enc.into_vec()
    }

    /// Decodes capabilities from `WifiCapabilites` protobuf bytes.
    pub fn decode(bytes: &[u8]) -> Result<Self, PbError> {
        let fields = pb::decode(bytes)?;
        Ok(Self(pb::fixed32(&fields, 1).unwrap_or(0)))
    }
}

/// `MiConnectProto.BleGattConfig` describing an out-of-band BLE GATT control endpoint.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BleGattConfig {
    /// Peer BLE MAC or platform identifier (field `1`).
    pub ble_address: String,
    /// GATT service UUID (`0000fcc0-36a2-11ea-8467-484d7e99a198`, field `2`).
    pub service_uuid: String,
    /// Read/notify characteristic UUID (`00000001-09da-4bed-9652-f507366fcfc5`, field `3`).
    pub characteristic_uuid_for_read: String,
    /// Write characteristic UUID (`00000002-09da-4bed-9652-f507366fcfc5`, field `4`).
    pub characteristic_uuid_for_write: String,
}

impl BleGattConfig {
    /// Encodes this BLE GATT config as protobuf bytes.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut enc = Encoder::new();
        if !self.ble_address.is_empty() {
            enc.text(1, &self.ble_address);
        }
        if !self.service_uuid.is_empty() {
            enc.text(2, &self.service_uuid);
        }
        if !self.characteristic_uuid_for_read.is_empty() {
            enc.text(3, &self.characteristic_uuid_for_read);
        }
        if !self.characteristic_uuid_for_write.is_empty() {
            enc.text(4, &self.characteristic_uuid_for_write);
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

/// `MiConnectProto.WifiP2pConfig` describing an Autonomous GO or legacy group.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct WifiP2pConfig {
    /// Legacy Wi-Fi Direct group SSID (field `1`, e.g. `DIRECT-xx-...`).
    pub ssid: String,
    /// WPA2 passphrase for joining the GO (field `2`).
    pub password: String,
    /// Operating channel frequency in MHz (field `3`, e.g. `5180` or `2412`).
    pub frequency_mhz: u32,
    /// Channel width or band selector (field `4`).
    pub channel_width_or_band: u32,
    /// P2P role or mode flags (field `5`).
    pub role_or_mode: u32,
    /// Additional group flags (field `6`).
    pub flags: u32,
    /// Optional peer Wi-Fi capabilities (field `7`).
    pub wifi_capabilities: Option<WifiCapabilities>,
    /// Optional KCP server endpoint inside the P2P subnet (field `8`).
    pub kcp_config: Option<KcpConfig>,
    /// Static IPv4 address suggested for the client, if any (field `9`).
    pub static_client_ipv4: String,
    /// Group Owner MAC address, if advertised (field `10`).
    pub server_mac_address: String,
}

impl WifiP2pConfig {
    /// Returns the service port carried in [`Self::kcp_config`], or `0` if absent.
    #[must_use]
    pub fn service_port(&self) -> u32 {
        self.kcp_config.as_ref().map_or(0, |k| k.port)
    }

    /// Returns the server IP carried in [`Self::kcp_config`], or `""` if absent.
    #[must_use]
    pub fn server_ip(&self) -> &str {
        self.kcp_config.as_ref().map_or("", |k| k.ip.as_str())
    }

    /// Encodes this config as protobuf bytes matching `micont_rtm.dll`.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut enc = Encoder::new();
        if !self.ssid.is_empty() {
            enc.text(1, &self.ssid);
        }
        if !self.password.is_empty() {
            enc.text(2, &self.password);
        }
        if self.frequency_mhz != 0 {
            enc.varint(3, u64::from(self.frequency_mhz));
        }
        if self.channel_width_or_band != 0 {
            enc.varint(4, u64::from(self.channel_width_or_band));
        }
        if self.role_or_mode != 0 {
            enc.varint(5, u64::from(self.role_or_mode));
        }
        if self.flags != 0 {
            enc.varint(6, u64::from(self.flags));
        }
        if let Some(caps) = self.wifi_capabilities {
            enc.bytes(7, &caps.encode());
        }
        if let Some(kcp) = &self.kcp_config {
            enc.bytes(8, &kcp.encode());
        }
        if !self.static_client_ipv4.is_empty() {
            enc.text(9, &self.static_client_ipv4);
        }
        if !self.server_mac_address.is_empty() {
            enc.text(10, &self.server_mac_address);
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
                (3, pb::Field::Varint(v)) => cfg.frequency_mhz = u32::try_from(v).unwrap_or(0),
                (4, pb::Field::Varint(v)) => {
                    cfg.channel_width_or_band = u32::try_from(v).unwrap_or(0);
                }
                (5, pb::Field::Varint(v)) => cfg.role_or_mode = u32::try_from(v).unwrap_or(0),
                (6, pb::Field::Varint(v)) => cfg.flags = u32::try_from(v).unwrap_or(0),
                (7, pb::Field::Bytes(v)) => {
                    cfg.wifi_capabilities = Some(WifiCapabilities::decode(&v)?);
                }
                (8, pb::Field::Bytes(v)) => cfg.kcp_config = Some(KcpConfig::decode(&v)?),
                (9, pb::Field::Bytes(v)) => {
                    cfg.static_client_ipv4 = String::from_utf8_lossy(&v).into_owned();
                }
                (10, pb::Field::Bytes(v)) => {
                    cfg.server_mac_address = String::from_utf8_lossy(&v).into_owned();
                }
                _ => {}
            }
        }
        Ok(cfg)
    }
}

/// `oneof` detail payload inside `ConnectMediumServerConfig`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConnectMediumServerDetail {
    /// Field `2` (`0x12`): `BleGattConfig`.
    BleGatt(BleGattConfig),
    /// Field `3` (`0x1A`): raw `BtRfCommConfig` bytes.
    BtRfComm(Vec<u8>),
    /// Field `4` (`0x22`): `KcpConfig`.
    Kcp(KcpConfig),
    /// Field `5` (`0x2A`): `WifiP2pConfig`.
    WifiP2p(WifiP2pConfig),
    /// Field `6` (`0x32`): raw `WifiAwareConfig` bytes.
    WifiAware(Vec<u8>),
}

/// `MiConnectProto.ConnectMediumServerConfig` (`f1` = `medium_type`, oneof `f2..=f6`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ConnectMediumServerConfig {
    /// Medium bitmask (`MEDIUM_P2P`, `MEDIUM_BLE`, etc.).
    pub medium_type: u32,
    /// Medium-specific server parameters.
    pub detail: Option<ConnectMediumServerDetail>,
}

impl ConnectMediumServerConfig {
    /// Encodes this server config as protobuf bytes.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut enc = Encoder::new();
        if self.medium_type != 0 {
            enc.varint(1, u64::from(self.medium_type));
        }
        match &self.detail {
            Some(ConnectMediumServerDetail::BleGatt(cfg)) => {
                enc.bytes(2, &cfg.encode());
            }
            Some(ConnectMediumServerDetail::BtRfComm(raw)) => {
                enc.bytes(3, raw);
            }
            Some(ConnectMediumServerDetail::Kcp(cfg)) => {
                enc.bytes(4, &cfg.encode());
            }
            Some(ConnectMediumServerDetail::WifiP2p(cfg)) => {
                enc.bytes(5, &cfg.encode());
            }
            Some(ConnectMediumServerDetail::WifiAware(raw)) => {
                enc.bytes(6, raw);
            }
            None => {}
        }
        enc.into_vec()
    }

    /// Decodes a `ConnectMediumServerConfig` from protobuf bytes.
    pub fn decode(bytes: &[u8]) -> Result<Self, PbError> {
        let fields = pb::decode(bytes)?;
        let mut cfg = Self::default();
        for field in fields {
            match (field.number, field.value) {
                (1, pb::Field::Varint(v)) => cfg.medium_type = u32::try_from(v).unwrap_or(0),
                (2, pb::Field::Bytes(v)) => {
                    cfg.detail = Some(ConnectMediumServerDetail::BleGatt(BleGattConfig::decode(
                        &v,
                    )?));
                }
                (3, pb::Field::Bytes(v)) => {
                    cfg.detail = Some(ConnectMediumServerDetail::BtRfComm(v));
                }
                (4, pb::Field::Bytes(v)) => {
                    cfg.detail = Some(ConnectMediumServerDetail::Kcp(KcpConfig::decode(&v)?));
                }
                (5, pb::Field::Bytes(v)) => {
                    cfg.detail = Some(ConnectMediumServerDetail::WifiP2p(WifiP2pConfig::decode(
                        &v,
                    )?));
                }
                (6, pb::Field::Bytes(v)) => {
                    cfg.detail = Some(ConnectMediumServerDetail::WifiAware(v));
                }
                _ => {}
            }
        }
        Ok(cfg)
    }
}

/// `MiConnectProto.ConnectMediumClientConfig` (`f1..=f5`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ConnectMediumClientConfig {
    /// Medium bitmask (`MEDIUM_P2P`, etc., field `1`).
    pub medium_type: u32,
    /// Client negotiation flags (field `2`).
    pub client_flags: u32,
    /// Client capability flags (field `3`).
    pub capability_flags: u32,
    /// Client P2P MAC address (field `4`).
    pub p2p_mac_address: String,
    /// Optional WLAN metadata string (field `5`).
    pub wlan_info: String,
}

impl ConnectMediumClientConfig {
    /// Encodes this client config as protobuf bytes.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut enc = Encoder::new();
        if self.medium_type != 0 {
            enc.varint(1, u64::from(self.medium_type));
        }
        if self.client_flags != 0 {
            enc.varint(2, u64::from(self.client_flags));
        }
        if self.capability_flags != 0 {
            enc.varint(3, u64::from(self.capability_flags));
        }
        if !self.p2p_mac_address.is_empty() {
            enc.text(4, &self.p2p_mac_address);
        }
        if !self.wlan_info.is_empty() {
            enc.text(5, &self.wlan_info);
        }
        enc.into_vec()
    }

    /// Decodes a `ConnectMediumClientConfig` from protobuf bytes.
    pub fn decode(bytes: &[u8]) -> Result<Self, PbError> {
        let fields = pb::decode(bytes)?;
        let mut cfg = Self::default();
        for field in fields {
            match (field.number, field.value) {
                (1, pb::Field::Varint(v)) => cfg.medium_type = u32::try_from(v).unwrap_or(0),
                (2, pb::Field::Varint(v)) => cfg.client_flags = u32::try_from(v).unwrap_or(0),
                (3, pb::Field::Varint(v)) => cfg.capability_flags = u32::try_from(v).unwrap_or(0),
                (4, pb::Field::Bytes(v)) => {
                    cfg.p2p_mac_address = String::from_utf8_lossy(&v).into_owned();
                }
                (5, pb::Field::Bytes(v)) => {
                    cfg.wlan_info = String::from_utf8_lossy(&v).into_owned();
                }
                _ => {}
            }
        }
        Ok(cfg)
    }
}

/// `MiConnectProto.LogiConnP2pRolePairInfo` (all 8 wire fields).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct P2pRolePairInfo {
    /// Local P2P role (field `1`).
    pub local_role: u32,
    /// Peer P2P role (field `2`).
    pub peer_role: u32,
    /// Whether this side can act as server / GO (field `3`).
    pub can_be_server: bool,
    /// Whether this side can act as client / GC (field `4`).
    pub can_be_client: bool,
    /// Preference score (field `5`).
    pub priority: u32,
    /// Band flags (field `6`).
    pub band_flags: u32,
    /// Reserved/extra integer field `7`.
    pub extra_field7: u32,
    /// Reserved/extra integer field `8`.
    pub extra_field8: u32,
}

impl P2pRolePairInfo {
    /// Encodes a role pair into protobuf bytes.
    #[must_use]
    pub fn encode(self) -> Vec<u8> {
        let mut enc = Encoder::new();
        if self.local_role != 0 {
            enc.varint(1, u64::from(self.local_role));
        }
        if self.peer_role != 0 {
            enc.varint(2, u64::from(self.peer_role));
        }
        if self.can_be_server {
            enc.varint(3, 1);
        }
        if self.can_be_client {
            enc.varint(4, 1);
        }
        if self.priority != 0 {
            enc.varint(5, u64::from(self.priority));
        }
        if self.band_flags != 0 {
            enc.varint(6, u64::from(self.band_flags));
        }
        if self.extra_field7 != 0 {
            enc.varint(7, u64::from(self.extra_field7));
        }
        if self.extra_field8 != 0 {
            enc.varint(8, u64::from(self.extra_field8));
        }
        enc.into_vec()
    }

    /// Decodes a role pair from protobuf bytes.
    pub fn decode(bytes: &[u8]) -> Result<Self, PbError> {
        let fields = pb::decode(bytes)?;
        let mut info = Self::default();
        for field in fields {
            if let pb::Field::Varint(v) = field.value {
                match field.number {
                    1 => info.local_role = u32::try_from(v).unwrap_or(0),
                    2 => info.peer_role = u32::try_from(v).unwrap_or(0),
                    3 => info.can_be_server = v != 0,
                    4 => info.can_be_client = v != 0,
                    5 => info.priority = u32::try_from(v).unwrap_or(0),
                    6 => info.band_flags = u32::try_from(v).unwrap_or(0),
                    7 => info.extra_field7 = u32::try_from(v).unwrap_or(0),
                    8 => info.extra_field8 = u32::try_from(v).unwrap_or(0),
                    _ => {}
                }
            }
        }
        Ok(info)
    }
}

/// `MiConnectProto.LogiConnQueryP2pRolePairFrame` (`f1`, `f2`, repeated `f3`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct QueryP2pRolePairFrame {
    /// Protocol version (field `1`).
    pub version: u32,
    /// Query flags (field `2`).
    pub flags: u32,
    /// Candidate role pairs proposed by the initiator (field `3`).
    pub role_pairs: Vec<P2pRolePairInfo>,
}

impl QueryP2pRolePairFrame {
    /// Encodes this frame as protobuf bytes.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut enc = Encoder::new();
        if self.version != 0 {
            enc.varint(1, u64::from(self.version));
        }
        if self.flags != 0 {
            enc.varint(2, u64::from(self.flags));
        }
        for pair in &self.role_pairs {
            enc.bytes(3, &pair.encode());
        }
        enc.into_vec()
    }

    /// Decodes a `QueryP2pRolePairFrame` from protobuf bytes.
    pub fn decode(bytes: &[u8]) -> Result<Self, PbError> {
        let fields = pb::decode(bytes)?;
        let mut frame = Self::default();
        for field in fields {
            match (field.number, field.value) {
                (1, pb::Field::Varint(v)) => frame.version = u32::try_from(v).unwrap_or(0),
                (2, pb::Field::Varint(v)) => frame.flags = u32::try_from(v).unwrap_or(0),
                (3, pb::Field::Bytes(v)) => frame.role_pairs.push(P2pRolePairInfo::decode(&v)?),
                _ => {}
            }
        }
        Ok(frame)
    }
}

/// `MiConnectProto.LogiConnAvailableP2pRolePairFrame` (`f1`, `f2`, optional `f3`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AvailableP2pRolePairFrame {
    /// Protocol version (field `1`).
    pub version: u32,
    /// Response flags (field `2`).
    pub flags: u32,
    /// Selected role pair, if any (field `3`).
    pub role_pair: Option<P2pRolePairInfo>,
}

impl AvailableP2pRolePairFrame {
    /// Encodes this frame as protobuf bytes.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut enc = Encoder::new();
        if self.version != 0 {
            enc.varint(1, u64::from(self.version));
        }
        if self.flags != 0 {
            enc.varint(2, u64::from(self.flags));
        }
        if let Some(pair) = self.role_pair {
            enc.bytes(3, &pair.encode());
        }
        enc.into_vec()
    }

    /// Decodes an `AvailableP2pRolePairFrame` from protobuf bytes.
    pub fn decode(bytes: &[u8]) -> Result<Self, PbError> {
        let fields = pb::decode(bytes)?;
        let mut frame = Self::default();
        for field in fields {
            match (field.number, field.value) {
                (1, pb::Field::Varint(v)) => frame.version = u32::try_from(v).unwrap_or(0),
                (2, pb::Field::Varint(v)) => frame.flags = u32::try_from(v).unwrap_or(0),
                (3, pb::Field::Bytes(v)) => {
                    frame.role_pair = Some(P2pRolePairInfo::decode(&v)?);
                }
                _ => {}
            }
        }
        Ok(frame)
    }
}

/// `MiConnectProto.LogiConnServerAvailableFrame` (`f1..=f5`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ServerAvailableFrame {
    /// Server endpoint config (field `1`).
    pub server_config: Option<ConnectMediumServerConfig>,
    /// Whether the server endpoint is ready (field `2`).
    pub available: bool,
    /// Optional opaque extension bytes (field `3`).
    pub extra_data: Vec<u8>,
    /// Status code (field `4`).
    pub status: u32,
    /// Optional negotiated P2P role pair answer (field `5`, tag `0x2A`).
    pub available_p2p_role_pair: Option<AvailableP2pRolePairFrame>,
}

impl ServerAvailableFrame {
    /// Encodes this frame as protobuf bytes.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut enc = Encoder::new();
        if let Some(cfg) = &self.server_config {
            enc.bytes(1, &cfg.encode());
        }
        if self.available {
            enc.varint(2, 1);
        }
        if !self.extra_data.is_empty() {
            enc.bytes(3, &self.extra_data);
        }
        if self.status != 0 {
            enc.varint(4, u64::from(self.status));
        }
        if let Some(role) = &self.available_p2p_role_pair {
            enc.bytes(5, &role.encode());
        }
        enc.into_vec()
    }

    /// Decodes a `ServerAvailableFrame` from protobuf bytes.
    pub fn decode(bytes: &[u8]) -> Result<Self, PbError> {
        let fields = pb::decode(bytes)?;
        let mut frame = Self::default();
        for field in fields {
            match (field.number, field.value) {
                (1, pb::Field::Bytes(v)) => {
                    frame.server_config = Some(ConnectMediumServerConfig::decode(&v)?);
                }
                (2, pb::Field::Varint(v)) => frame.available = v != 0,
                (3, pb::Field::Bytes(v)) => frame.extra_data = v,
                (4, pb::Field::Varint(v)) => frame.status = u32::try_from(v).unwrap_or(0),
                (5, pb::Field::Bytes(v)) => {
                    frame.available_p2p_role_pair = Some(AvailableP2pRolePairFrame::decode(&v)?);
                }
                _ => {}
            }
        }
        Ok(frame)
    }

    /// Convenience accessor returning the embedded `WifiP2pConfig`, if any.
    #[must_use]
    pub fn wifi_p2p(&self) -> Option<&WifiP2pConfig> {
        match self.server_config.as_ref()?.detail.as_ref()? {
            ConnectMediumServerDetail::WifiP2p(cfg) => Some(cfg),
            _ => None,
        }
    }
}

/// `MiConnectProto.LogiConnServerQueryFrame` (`f1..=f5`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ServerQueryFrame {
    /// Client config descriptor (field `1`).
    pub client_config: Option<ConnectMediumClientConfig>,
    /// Whether the querying peer can host as server/GO (field `2`).
    pub can_be_server: bool,
    /// Whether the querying peer can join as client/GC (field `3`).
    pub can_be_client: bool,
    /// Query flags (field `4`).
    pub flags: u32,
    /// Optional P2P role pair query payload (field `5`, tag `0x2A`).
    pub query_p2p_role_pair: Option<QueryP2pRolePairFrame>,
}

impl ServerQueryFrame {
    /// Encodes this frame as protobuf bytes.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut enc = Encoder::new();
        if let Some(cfg) = &self.client_config {
            enc.bytes(1, &cfg.encode());
        }
        if self.can_be_server {
            enc.varint(2, 1);
        }
        if self.can_be_client {
            enc.varint(3, 1);
        }
        if self.flags != 0 {
            enc.varint(4, u64::from(self.flags));
        }
        if let Some(role) = &self.query_p2p_role_pair {
            enc.bytes(5, &role.encode());
        }
        enc.into_vec()
    }

    /// Decodes a `ServerQueryFrame` from protobuf bytes.
    pub fn decode(bytes: &[u8]) -> Result<Self, PbError> {
        let fields = pb::decode(bytes)?;
        let mut frame = Self::default();
        for field in fields {
            match (field.number, field.value) {
                (1, pb::Field::Bytes(v)) => {
                    frame.client_config = Some(ConnectMediumClientConfig::decode(&v)?);
                }
                (2, pb::Field::Varint(v)) => frame.can_be_server = v != 0,
                (3, pb::Field::Varint(v)) => frame.can_be_client = v != 0,
                (4, pb::Field::Varint(v)) => frame.flags = u32::try_from(v).unwrap_or(0),
                (5, pb::Field::Bytes(v)) => {
                    frame.query_p2p_role_pair = Some(QueryP2pRolePairFrame::decode(&v)?);
                }
                _ => {}
            }
        }
        Ok(frame)
    }
}

/// `MiConnectProto.LogiConnClientIntroductionFrame` (`f1..=f5`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ClientIntroductionFrame {
    /// Client identifier bytes (field `1`).
    pub client_id: Vec<u8>,
    /// Optional auth/verification bytes (field `2`).
    pub auth_data: Vec<u8>,
    /// Whether the client is reusing an existing physical link (field `3`).
    pub reuse_existing: bool,
    /// Client MAC address string (field `4`).
    pub mac_addr: String,
    /// Optional client medium config (field `5`).
    pub client_config: Option<ConnectMediumClientConfig>,
}

impl ClientIntroductionFrame {
    /// Encodes this frame as protobuf bytes.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut enc = Encoder::new();
        if !self.client_id.is_empty() {
            enc.bytes(1, &self.client_id);
        }
        if !self.auth_data.is_empty() {
            enc.bytes(2, &self.auth_data);
        }
        if self.reuse_existing {
            enc.varint(3, 1);
        }
        if !self.mac_addr.is_empty() {
            enc.text(4, &self.mac_addr);
        }
        if let Some(cfg) = &self.client_config {
            enc.bytes(5, &cfg.encode());
        }
        enc.into_vec()
    }

    /// Decodes a `ClientIntroductionFrame` from protobuf bytes.
    pub fn decode(bytes: &[u8]) -> Result<Self, PbError> {
        let fields = pb::decode(bytes)?;
        let mut frame = Self::default();
        for field in fields {
            match (field.number, field.value) {
                (1, pb::Field::Bytes(v)) => frame.client_id = v,
                (2, pb::Field::Bytes(v)) => frame.auth_data = v,
                (3, pb::Field::Varint(v)) => frame.reuse_existing = v != 0,
                (4, pb::Field::Bytes(v)) => {
                    frame.mac_addr = String::from_utf8_lossy(&v).into_owned();
                }
                (5, pb::Field::Bytes(v)) => {
                    frame.client_config = Some(ConnectMediumClientConfig::decode(&v)?);
                }
                _ => {}
            }
        }
        Ok(frame)
    }
}

/// `MiConnectProto.LogiConnClientIntroductionAckFrame` (`f1` = `bytes`, tag `0x0A`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ClientIntroductionAckFrame {
    /// Opaque acknowledgement payload bytes (field `1`).
    pub ack_data: Vec<u8>,
}

impl ClientIntroductionAckFrame {
    /// Encodes this frame as protobuf bytes.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut enc = Encoder::new();
        if !self.ack_data.is_empty() {
            enc.bytes(1, &self.ack_data);
        }
        enc.into_vec()
    }

    /// Decodes a `ClientIntroductionAckFrame` from protobuf bytes.
    pub fn decode(bytes: &[u8]) -> Result<Self, PbError> {
        let fields = pb::decode(bytes)?;
        let ack_data = pb::bytes(&fields, 1).map_or_default(<[u8]>::to_vec);
        Ok(Self { ack_data })
    }
}

/// `MiConnectProto.LogiConnUpgradeFrame` (`f1` = `frame_type`, oneof `f2..=f5`).
///
/// Carried in field `8` (tag `0x42`) of `LogiConnInnerFrame` or directly over
/// the `0xFCC0` BLE GATT control channel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkUpgradeFrame {
    /// `LogiConnServerAvailableFrame` (`f1 = 1`, `oneof` field `2`, tag `0x12`).
    ServerAvailable(ServerAvailableFrame),
    /// `LogiConnServerQueryFrame` (`f1 = 2`, `oneof` field `3`, tag `0x1A`).
    ServerQuery(ServerQueryFrame),
    /// `LogiConnClientIntroductionFrame` (`f1 = 3`, `oneof` field `4`, tag `0x22`).
    ClientIntroduction(ClientIntroductionFrame),
    /// `LogiConnClientIntroductionAckFrame` (`f1 = 4`, `oneof` field `5`, tag `0x2A`).
    ClientIntroductionAck(ClientIntroductionAckFrame),
}

impl LinkUpgradeFrame {
    /// Encodes this frame as protobuf wire bytes matching `micont_rtm.dll`.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut outer = Encoder::new();
        match self {
            Self::ServerAvailable(inner) => {
                outer.varint(1, u64::from(FRAME_SERVER_AVAILABLE));
                outer.bytes(2, &inner.encode());
            }
            Self::ServerQuery(inner) => {
                outer.varint(1, u64::from(FRAME_SERVER_QUERY));
                outer.bytes(3, &inner.encode());
            }
            Self::ClientIntroduction(inner) => {
                outer.varint(1, u64::from(FRAME_CLIENT_INTRODUCTION));
                outer.bytes(4, &inner.encode());
            }
            Self::ClientIntroductionAck(inner) => {
                outer.varint(1, u64::from(FRAME_CLIENT_INTRODUCTION_ACK));
                outer.bytes(5, &inner.encode());
            }
        }
        outer.into_vec()
    }

    /// Decodes a `LinkUpgradeFrame` from protobuf wire bytes.
    pub fn decode(bytes: &[u8]) -> Result<Self, PbError> {
        let fields = pb::decode(bytes)?;
        for field in &fields {
            if let pb::Field::Bytes(payload) = &field.value {
                match field.number {
                    2 => {
                        return Ok(Self::ServerAvailable(ServerAvailableFrame::decode(
                            payload,
                        )?));
                    }
                    3 => return Ok(Self::ServerQuery(ServerQueryFrame::decode(payload)?)),
                    4 => {
                        return Ok(Self::ClientIntroduction(ClientIntroductionFrame::decode(
                            payload,
                        )?));
                    }
                    5 => {
                        return Ok(Self::ClientIntroductionAck(
                            ClientIntroductionAckFrame::decode(payload)?,
                        ));
                    }
                    _ => {}
                }
            }
        }
        Err(PbError::Truncated)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[allow(clippy::too_many_lines)]
    fn round_trips_all_link_upgrade_frames_and_matches_official_wire_tags() {
        let caps = WifiCapabilities::from_bits(
            WifiCapabilities::BAND_5GHZ
                | WifiCapabilities::STA_GO_CONCURRENCY
                | WifiCapabilities::ROLE_GO
                | WifiCapabilities::ROLE_GC,
        );
        let caps_bytes = caps.encode();
        assert_eq!(caps_bytes[0], 0x0D);
        assert_eq!(WifiCapabilities::decode(&caps_bytes).unwrap(), caps);

        let p2p_cfg = WifiP2pConfig {
            ssid: "DIRECT-ML-Test".to_owned(),
            password: "test-passphrase-123".to_owned(),
            frequency_mhz: 5180,
            channel_width_or_band: 80,
            role_or_mode: 1,
            flags: 2,
            wifi_capabilities: Some(caps),
            kcp_config: Some(KcpConfig {
                ip: "192.168.137.1".to_owned(),
                port: 37_977,
            }),
            static_client_ipv4: "192.168.137.2".to_owned(),
            server_mac_address: "AA:BB:CC:DD:EE:FF".to_owned(),
        };
        let p2p_fields = pb::decode(&p2p_cfg.encode()).expect("decode p2p fields");
        assert!(p2p_fields.iter().any(|f| f.number == 7));
        assert!(p2p_fields.iter().any(|f| f.number == 8));
        assert_eq!(pb::text(&p2p_fields, 9).as_deref(), Some("192.168.137.2"));
        assert_eq!(
            pb::text(&p2p_fields, 10).as_deref(),
            Some("AA:BB:CC:DD:EE:FF")
        );

        let server_avail = LinkUpgradeFrame::ServerAvailable(ServerAvailableFrame {
            server_config: Some(ConnectMediumServerConfig {
                medium_type: MEDIUM_P2P,
                detail: Some(ConnectMediumServerDetail::WifiP2p(p2p_cfg)),
            }),
            available: true,
            extra_data: vec![0x01, 0x02],
            status: 0,
            available_p2p_role_pair: Some(AvailableP2pRolePairFrame {
                version: 1,
                flags: 0,
                role_pair: Some(P2pRolePairInfo {
                    local_role: 1,
                    peer_role: 2,
                    can_be_server: true,
                    can_be_client: false,
                    priority: 100,
                    band_flags: 1,
                    extra_field7: 7,
                    extra_field8: 8,
                }),
            }),
        });
        let sa_wire = server_avail.encode();
        let sa_top = pb::decode(&sa_wire).unwrap();
        assert_eq!(
            pb::varint(&sa_top, 1),
            Some(u64::from(FRAME_SERVER_AVAILABLE))
        );
        assert!(sa_top.iter().any(|f| f.number == 2));
        let sa_inner = pb::decode(pb::bytes(&sa_top, 2).unwrap()).unwrap();
        assert!(sa_inner.iter().any(|f| f.number == 5));
        let srv_cfg_fields = pb::decode(pb::bytes(&sa_inner, 1).unwrap()).unwrap();
        assert!(srv_cfg_fields.iter().any(|f| f.number == 5));

        let server_query = LinkUpgradeFrame::ServerQuery(ServerQueryFrame {
            client_config: Some(ConnectMediumClientConfig {
                medium_type: MEDIUM_P2P,
                client_flags: 1,
                capability_flags: caps.to_bits(),
                p2p_mac_address: "02:11:22:33:44:55".to_owned(),
                wlan_info: "5g".to_owned(),
            }),
            can_be_server: false,
            can_be_client: true,
            flags: 3,
            query_p2p_role_pair: Some(QueryP2pRolePairFrame {
                version: 1,
                flags: 2,
                role_pairs: vec![P2pRolePairInfo {
                    local_role: 2,
                    peer_role: 1,
                    can_be_server: false,
                    can_be_client: true,
                    priority: 90,
                    band_flags: 2,
                    extra_field7: 0,
                    extra_field8: 0,
                }],
            }),
        });
        let query_wire = server_query.encode();
        let query_top = pb::decode(&query_wire).unwrap();
        assert_eq!(
            pb::varint(&query_top, 1),
            Some(u64::from(FRAME_SERVER_QUERY))
        );
        assert!(query_top.iter().any(|f| f.number == 3));
        let query_inner = pb::decode(pb::bytes(&query_top, 3).unwrap()).unwrap();
        assert!(query_inner.iter().any(|f| f.number == 5));

        let intro = LinkUpgradeFrame::ClientIntroduction(ClientIntroductionFrame {
            client_id: b"28DD5FF0".to_vec(),
            auth_data: vec![0xAA, 0xBB],
            reuse_existing: true,
            mac_addr: "02:AA:BB:CC:DD:EE".to_owned(),
            client_config: Some(ConnectMediumClientConfig {
                medium_type: MEDIUM_P2P,
                ..ConnectMediumClientConfig::default()
            }),
        });
        let intro_top = pb::decode(&intro.encode()).unwrap();
        assert!(intro_top.iter().any(|f| f.number == 4));

        let ack = LinkUpgradeFrame::ClientIntroductionAck(ClientIntroductionAckFrame {
            ack_data: vec![0x00, 0x01],
        });
        let ack_wire = ack.encode();
        let ack_top = pb::decode(&ack_wire).unwrap();
        assert!(ack_top.iter().any(|f| f.number == 5));
        let ack_inner = pb::bytes(&ack_top, 5).unwrap();
        assert_eq!(ack_inner, &[0x0A, 0x02, 0x00, 0x01]);

        for frame in [server_avail, server_query, intro, ack] {
            let encoded = frame.encode();
            let decoded = LinkUpgradeFrame::decode(&encoded).expect("decode link upgrade frame");
            assert_eq!(decoded, frame);
        }
    }
}
