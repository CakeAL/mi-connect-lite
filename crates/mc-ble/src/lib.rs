//! Platform-independent Xiaomi BLE service data. The host owns the radio.

use std::collections::HashMap;
use std::net::Ipv4Addr;

use serde::{Deserialize, Serialize};

pub mod transport;

/// Default TTL (in seconds) for cached `FC66` discovery hints.
pub const DEFAULT_HINT_TTL_SECS: f64 = 120.0;
/// Xiaomi Bluetooth SIG company identifier (`0x038F`).
pub const XIAOMI_BLE_COMPANY_ID: u16 = 0x038F;

/// Crate name for the CLI inventory.
pub const CRATE: &str = "mc-ble";
/// Role in device discovery.
pub const ROLE: &str = "Decodes Xiaomi FC66 service data into unverified discovery hints.";

/// A candidate endpoint. Authenticate the peer before trusting its identity.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BleHint {
    /// Four-byte short DID, in uppercase hexadecimal.
    pub did: String,
    /// Advertised two-byte account hash.
    pub uid_hash_hex: String,
    /// Advertised IPv4 endpoint.
    pub ip: Ipv4Addr,
    /// UDP/KCP port.
    pub port: u16,
    /// Lyra device type.
    pub device_type: u8,
}

/// Decode the first 24 bytes of version 2 FC66 data, excluding the service UUID.
#[must_use]
pub fn parse_fc66(data: &[u8]) -> Option<BleHint> {
    let data = data.get(..24)?;
    if data[0] != 2 {
        return None;
    }
    let did = u32::from_be_bytes(data[3..7].try_into().ok()?);
    let account = u16::from_be_bytes([data[7], data[8]]);
    let ip = Ipv4Addr::new(data[18], data[19], data[20], data[21]);
    let port = u16::from_be_bytes([data[22], data[23]]);
    if did == 0 || matches!(data[18], 0 | 127 | 224..=255) || port == 0 {
        return None;
    }
    Some(BleHint {
        did: format!("{did:08X}"),
        uid_hash_hex: format!("{account:04X}"),
        ip,
        port,
        device_type: data[2],
    })
}

/// Encode a version-2 24-byte Xiaomi `FC66` service data payload (excluding UUID `0xFC66`).
#[must_use]
pub fn encode_fc66(hint: &BleHint) -> Option<[u8; 24]> {
    let did = u32::from_str_radix(hint.did.trim(), 16).ok()?;
    let account = u16::from_str_radix(hint.uid_hash_hex.trim(), 16).ok()?;
    let octets = hint.ip.octets();
    if did == 0 || matches!(octets[0], 0 | 127 | 224..=255) || hint.port == 0 {
        return None;
    }
    let mut out = [0_u8; 24];
    out[0] = 2;
    out[2] = hint.device_type;
    out[3..7].copy_from_slice(&did.to_be_bytes());
    out[7..9].copy_from_slice(&account.to_be_bytes());
    out[18..22].copy_from_slice(&octets);
    out[22..24].copy_from_slice(&hint.port.to_be_bytes());
    Some(out)
}

/// Relaxed representation of a version-2 24-byte Xiaomi `FC66` payload that
/// permits missing IPv4/port (`0.0.0.0:0`) for offline / no-Wi-Fi discovery.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BleAdvertInfo {
    /// Protocol version byte (`data[0]`, currently `2`).
    pub version: u8,
    /// Flags byte (`data[1]`).
    pub flags: u8,
    /// Lyra device type byte (`data[2]`).
    pub device_type: u8,
    /// Four-byte short DID in uppercase hex (`data[3..7]`).
    pub did: String,
    /// Two-byte account hash in uppercase hex (`data[7..9]`).
    pub uid_hash_hex: String,
    /// Reserved capability/extension bytes (`data[9..18]`).
    pub extra_bytes: [u8; 9],
    /// Optional advertised LAN IPv4 (`None` for `0.0.0.0`, loopback, or multicast).
    pub ip: Option<Ipv4Addr>,
    /// Optional advertised UDP/KCP port (`None` when zero).
    pub port: Option<u16>,
}

/// Decodes a version-2 `FC66` payload (18-byte offline or 24-byte online) without requiring a valid LAN IPv4/port.
#[must_use]
pub fn parse_fc66_relaxed(data: &[u8]) -> Option<BleAdvertInfo> {
    if data.len() < 18 || data[0] != 2 {
        return None;
    }
    let did = u32::from_be_bytes(data[3..7].try_into().ok()?);
    if did == 0 {
        return None;
    }
    let account = u16::from_be_bytes([data[7], data[8]]);
    let mut extra_bytes = [0_u8; 9];
    extra_bytes.copy_from_slice(&data[9..18]);
    let (ip, port) = if data.len() >= 24 {
        let raw_ip = Ipv4Addr::new(data[18], data[19], data[20], data[21]);
        let ip = (!matches!(data[18], 0 | 127 | 224..=255)).then_some(raw_ip);
        let raw_port = u16::from_be_bytes([data[22], data[23]]);
        let port = (raw_port != 0).then_some(raw_port);
        (ip, port)
    } else {
        (None, None)
    };
    Some(BleAdvertInfo {
        version: data[0],
        flags: data[1],
        device_type: data[2],
        did: format!("{did:08X}"),
        uid_hash_hex: format!("{account:04X}"),
        extra_bytes,
        ip,
        port,
    })
}

/// Encodes a [`BleAdvertInfo`] into its compact on-wire `FC66` length:
/// 18 bytes when offline (omitting IPv4/port so legacy BLE PDUs fit in 31 B),
/// or 24 bytes when both `ip` and `port` are present.
#[must_use]
pub fn encode_fc66_wire(info: &BleAdvertInfo) -> Option<Vec<u8>> {
    let full = encode_fc66_relaxed(info)?;
    if info.ip.is_some() && info.port.is_some() {
        Some(full.to_vec())
    } else {
        Some(full[..18].to_vec())
    }
}

/// Decoded Xiaomi `0x038F` Manufacturer Specific Data payload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum XiaomiMfgAdvert {
    /// Type `0x13` Lyra discovery record (offline or online with IPv4/port).
    LyraDiscovery {
        /// Four-byte flags/token matching `FC66[14..18]`.
        flags_token: [u8; 4],
        /// Optional LAN IPv4 address when online bit `0x80` of `flags_token[1]` is set.
        ip: Option<Ipv4Addr>,
        /// Optional LAN UDP/KCP port when online.
        port: Option<u16>,
        /// Short UTF-8 device name from TLV `0x20 | len`, if present.
        device_name: String,
        /// Remaining trailing bytes after the optional device name TLV.
        trailer: Vec<u8>,
    },
    /// Type `0x1E 0x11` account-scoped offline beacon carrying `uid_hash` and `device_type`.
    AccountBeacon {
        /// Two-byte account hash in uppercase hex (`data[14..16]`).
        uid_hash_hex: String,
        /// Lyra device type (`data[17]`).
        device_type: u8,
        /// Raw manufacturer data bytes.
        payload: Vec<u8>,
    },
    /// Any other Xiaomi `0x038F` IoT/ecosystem payload.
    Unknown,
}

/// Parses Xiaomi `0x038F` Manufacturer Specific Data (excluding the 2-byte company ID).
#[must_use]
pub fn parse_xiaomi_mfg(data: &[u8]) -> XiaomiMfgAdvert {
    if data.len() >= 7 && data[1] == 0x13 && usize::from(data[0]) + 2 <= data.len() {
        let flags_token = [data[2], data[3], data[4], data[5]];
        let has_endpoint = (data[3] & 0x80) != 0 && data.len() >= 13;
        let (ip, port, cursor) = if has_endpoint {
            let raw_ip = Ipv4Addr::new(data[6], data[7], data[8], data[9]);
            let ip = (!matches!(data[6], 0 | 127 | 224..=255)).then_some(raw_ip);
            let raw_port = u16::from_be_bytes([data[10], data[11]]);
            let port = (raw_port != 0).then_some(raw_port);
            (ip, port, 12)
        } else {
            (None, None, 6)
        };
        let (device_name, trailer) = if cursor < data.len() && (data[cursor] & 0xF0) == 0x20 {
            let name_len = usize::from(data[cursor] & 0x0F);
            let name_start = cursor + 1;
            let name_end = name_start + name_len;
            if name_end <= data.len() {
                (
                    String::from_utf8_lossy(&data[name_start..name_end]).into_owned(),
                    data[name_end..].to_vec(),
                )
            } else {
                (String::new(), data[cursor..].to_vec())
            }
        } else {
            (String::new(), data[cursor..].to_vec())
        };
        return XiaomiMfgAdvert::LyraDiscovery {
            flags_token,
            ip,
            port,
            device_name,
            trailer,
        };
    }
    if data.len() >= 18 && data[0] == 0x1E && data[1] == 0x11 {
        let uid_hash = u16::from_be_bytes([data[14], data[15]]);
        return XiaomiMfgAdvert::AccountBeacon {
            uid_hash_hex: format!("{uid_hash:04X}"),
            device_type: data[17],
            payload: data.to_vec(),
        };
    }
    XiaomiMfgAdvert::Unknown
}

/// Encodes a Xiaomi `0x038F` type `0x13` `LyraDiscovery` manufacturer payload
/// (excluding the 2-byte company ID `0x038F`).
///
/// `device_name` is truncated safely on a UTF-8 character boundary to at most
/// 15 bytes (`0x20 | len` TLV limit). When both `ip` and `port` are provided,
/// bit `0x80` of `flags_token[1]` is set and the 6-byte big-endian endpoint is
/// inserted before the name TLV.
#[must_use]
pub fn encode_xiaomi_mfg_lyra_discovery(
    flags_token: [u8; 4],
    ip: Option<Ipv4Addr>,
    port: Option<u16>,
    device_name: &str,
    trailer: &[u8],
) -> Vec<u8> {
    let mut name_end = device_name.len().min(15);
    while name_end > 0 && !device_name.is_char_boundary(name_end) {
        name_end -= 1;
    }
    let name_bytes = &device_name.as_bytes()[..name_end];
    let has_endpoint = ip.is_some() && port.is_some();

    let mut body = Vec::with_capacity(4 + 6 + 1 + name_bytes.len() + trailer.len());
    body.push(flags_token[0]);
    body.push(if has_endpoint {
        flags_token[1] | 0x80
    } else {
        flags_token[1] & 0x7F
    });
    body.push(flags_token[2]);
    body.push(flags_token[3]);
    if let (Some(addr), Some(p)) = (ip, port) {
        body.extend_from_slice(&addr.octets());
        body.extend_from_slice(&p.to_be_bytes());
    }
    let name_len = u8::try_from(name_bytes.len()).unwrap_or(15);
    body.push(0x20 | name_len);
    body.extend_from_slice(name_bytes);
    body.extend_from_slice(trailer);

    let mut out = Vec::with_capacity(2 + body.len());
    out.push(u8::try_from(body.len()).unwrap_or(u8::MAX));
    out.push(0x13);
    out.extend_from_slice(&body);
    out
}

/// Encodes a [`BleAdvertInfo`] into a 24-byte `FC66` payload (`0.0.0.0:0` allowed).
#[must_use]
pub fn encode_fc66_relaxed(info: &BleAdvertInfo) -> Option<[u8; 24]> {
    let did = u32::from_str_radix(info.did.trim(), 16).ok()?;
    let account = u16::from_str_radix(info.uid_hash_hex.trim(), 16).ok()?;
    if did == 0 {
        return None;
    }
    let mut out = [0_u8; 24];
    out[0] = info.version;
    out[1] = info.flags;
    out[2] = info.device_type;
    out[3..7].copy_from_slice(&did.to_be_bytes());
    out[7..9].copy_from_slice(&account.to_be_bytes());
    out[9..18].copy_from_slice(&info.extra_bytes);
    if let Some(ip) = info.ip {
        out[18..22].copy_from_slice(&ip.octets());
    }
    if let Some(port) = info.port {
        out[22..24].copy_from_slice(&port.to_be_bytes());
    }
    Some(out)
}

/// Formats a 48-bit Bluetooth address as uppercase colon-separated hex (`AA:BB:CC:DD:EE:FF`).
#[must_use]
pub fn format_ble_address(addr: u64) -> String {
    let b = addr.to_be_bytes();
    format!(
        "{:02X}:{:02X}:{:02X}:{:02X}:{:02X}:{:02X}",
        b[2], b[3], b[4], b[5], b[6], b[7]
    )
}

/// Parses a 48-bit Bluetooth address accepting `:`, `-`, or contiguous 12-hex-digit strings.
#[must_use]
pub fn parse_ble_address(text: &str) -> Option<u64> {
    let cleaned: String = text
        .trim()
        .chars()
        .filter(|c| *c != ':' && *c != '-')
        .collect();
    if cleaned.len() != 12 || !cleaned.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    u64::from_str_radix(&cleaned, 16).ok()
}

/// Cross-platform TTL cache for passive `FC66` discovery hints (shared by macOS & Windows).
#[derive(Debug, Clone)]
pub struct BleHintCache {
    ttl_secs: f64,
    entries: HashMap<String, (BleHint, f64)>,
}

impl Default for BleHintCache {
    fn default() -> Self {
        Self::new(DEFAULT_HINT_TTL_SECS)
    }
}

impl BleHintCache {
    /// Creates a hint cache retaining entries for `ttl_secs`.
    #[must_use]
    pub fn new(ttl_secs: f64) -> Self {
        Self {
            ttl_secs: ttl_secs.max(1.0),
            entries: HashMap::new(),
        }
    }

    /// Inserts or refreshes a hint observed at monotonic timestamp `now_secs`.
    pub fn upsert(&mut self, hint: BleHint, now_secs: f64) {
        self.entries.insert(hint.did.clone(), (hint, now_secs));
    }

    /// Prunes expired hints and returns remaining entries sorted deterministically
    /// by short DID and then socket endpoint.
    #[must_use]
    pub fn valid_sorted(&mut self, now_secs: f64) -> Vec<BleHint> {
        let ttl = self.ttl_secs;
        self.entries
            .retain(|_, (_, seen_at)| (now_secs - *seen_at) <= ttl);
        let mut hints: Vec<BleHint> = self.entries.values().map(|(h, _)| h.clone()).collect();
        hints.sort_by(|a, b| {
            a.did
                .cmp(&b.did)
                .then_with(|| a.ip.cmp(&b.ip))
                .then_with(|| a.port.cmp(&b.port))
        });
        hints
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_network_order_and_ignores_extensions() {
        let mut data = [0; 25];
        data[..9].copy_from_slice(&[2, 0, 1, 0, 1, 2, 0xab, 0, 0xef]);
        data[18..].copy_from_slice(&[192, 0, 2, 8, 0x12, 0x34, 99]);
        let hint = parse_fc66(&data).unwrap();
        assert_eq!(hint.did, "000102AB");
        assert_eq!(hint.uid_hash_hex, "00EF");
        assert_eq!(hint.port, 0x1234);
        assert_eq!(hint.ip, Ipv4Addr::new(192, 0, 2, 8));
        assert_eq!(parse_fc66(&data[..24]), Some(hint));
    }

    #[test]
    fn rejects_invalid_identity_or_endpoint() {
        let mut data = [1; 24];
        data[0] = 2;
        for len in 0..24 {
            assert!(parse_fc66(&data[..len]).is_none());
        }
        for octet in [0, 127, 224, 255] {
            data[18] = octet;
            assert!(parse_fc66(&data).is_none());
        }
        data[18] = 10;
        data[3..7].fill(0);
        assert!(parse_fc66(&data).is_none());
        data[3] = 1;
        data[22..].fill(0);
        assert!(parse_fc66(&data).is_none());
    }

    #[test]
    fn encodes_fc66_round_trip_and_caches_with_ttl_sorting() {
        let hint = BleHint {
            did: "28DD5FF0".to_owned(),
            uid_hash_hex: "AF5F".to_owned(),
            ip: Ipv4Addr::new(192, 168, 1, 42),
            port: 35863,
            device_type: 21,
        };
        let raw = encode_fc66(&hint).expect("valid encode");
        assert_eq!(parse_fc66(&raw), Some(hint.clone()));

        let mut cache = BleHintCache::new(120.0);
        let hint_a = BleHint {
            did: "0000000A".to_owned(),
            ..hint.clone()
        };
        cache.upsert(hint.clone(), 10.0);
        cache.upsert(hint_a.clone(), 100.0);
        assert_eq!(cache.valid_sorted(50.0), vec![hint_a.clone(), hint.clone()]);
        assert_eq!(cache.valid_sorted(131.0), vec![hint_a]);
    }

    #[test]
    fn relaxed_fc66_supports_offline_and_online_round_trips() {
        let offline = BleAdvertInfo {
            version: 2,
            flags: 0x01,
            device_type: 21,
            did: "C01FDDF5".to_owned(),
            uid_hash_hex: "AF5F".to_owned(),
            extra_bytes: [0, 1, 2, 3, 4, 5, 6, 7, 8],
            ip: None,
            port: None,
        };
        let raw = encode_fc66_relaxed(&offline).expect("encode offline");
        assert_eq!(&raw[18..24], &[0, 0, 0, 0, 0, 0]);
        assert!(parse_fc66(&raw).is_none());
        assert_eq!(parse_fc66_relaxed(&raw), Some(offline.clone()));

        let online = BleAdvertInfo {
            ip: Some(Ipv4Addr::new(192, 168, 0, 102)),
            port: Some(60_562),
            ..offline
        };
        let raw_online = encode_fc66_relaxed(&online).expect("encode online");
        assert_eq!(parse_fc66_relaxed(&raw_online), Some(online));
        assert!(parse_fc66(&raw_online).is_some());
    }

    #[test]
    fn wire_fc66_uses_18_bytes_offline_and_24_bytes_online() {
        let offline = BleAdvertInfo {
            version: 2,
            flags: 0x09,
            device_type: 1,
            did: "11223344".to_owned(),
            uid_hash_hex: "ABCD".to_owned(),
            extra_bytes: [4, 5, 6, 7, 3, 0xA1, 0x20, 0x54, 0xBD],
            ip: None,
            port: None,
        };
        let wire_offline = encode_fc66_wire(&offline).expect("encode offline wire");
        assert_eq!(wire_offline.len(), 18);
        assert_eq!(parse_fc66_relaxed(&wire_offline), Some(offline.clone()));
        assert!(parse_fc66_relaxed(&wire_offline[..17]).is_none());

        let online = BleAdvertInfo {
            ip: Some(Ipv4Addr::new(192, 0, 2, 10)),
            port: Some(45_678),
            ..offline
        };
        let wire_online = encode_fc66_wire(&online).expect("encode online wire");
        assert_eq!(wire_online.len(), 24);
        assert_eq!(parse_fc66_relaxed(&wire_online), Some(online));
    }

    #[test]
    fn parses_xiaomi_mfg_lyra_discovery_account_beacon_and_unknown() {
        // Offline 0x13: body_len=0x11, type=0x13, token=[A1,20,54,BD], name="TestPhone" (len 9 -> 0x29), trailer=[BC,21,01,36]
        let mut offline_13 = vec![0x11, 0x13, 0xA1, 0x20, 0x54, 0xBD, 0x29];
        offline_13.extend_from_slice(b"TestPhone");
        offline_13.extend_from_slice(&[0xBC, 0x21, 0x01, 0x36]);
        assert_eq!(
            parse_xiaomi_mfg(&offline_13),
            XiaomiMfgAdvert::LyraDiscovery {
                flags_token: [0xA1, 0x20, 0x54, 0xBD],
                ip: None,
                port: None,
                device_name: "TestPhone".to_owned(),
                trailer: vec![0xBC, 0x21, 0x01, 0x36],
            }
        );

        // Online 0x13: token[1] has 0x80 bit -> IPv4 192.0.2.10, port 45678 (0xB26E)
        let mut online_13 = vec![
            0x17, 0x13, 0xA1, 0x81, 0x54, 0xBD, 192, 0, 2, 10, 0xB2, 0x6E, 0x29,
        ];
        online_13.extend_from_slice(b"TestPhone");
        online_13.extend_from_slice(&[0xBC, 0x21, 0x01, 0x36]);
        assert_eq!(
            parse_xiaomi_mfg(&online_13),
            XiaomiMfgAdvert::LyraDiscovery {
                flags_token: [0xA1, 0x81, 0x54, 0xBD],
                ip: Some(Ipv4Addr::new(192, 0, 2, 10)),
                port: Some(45_678),
                device_name: "TestPhone".to_owned(),
                trailer: vec![0xBC, 0x21, 0x01, 0x36],
            }
        );

        // Type 0x1E 0x11 AccountBeacon (20 bytes): uid_hash at 14..16 = ABCD, device_type at 17 = 1
        let beacon = vec![
            0x1E, 0x11, 0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 0xAB, 0xCD, 0x57, 0x01, 0x03, 0x02,
        ];
        assert_eq!(
            parse_xiaomi_mfg(&beacon),
            XiaomiMfgAdvert::AccountBeacon {
                uid_hash_hex: "ABCD".to_owned(),
                device_type: 1,
                payload: beacon.clone(),
            }
        );

        // Unrelated Xiaomi IoT packet
        let iot = vec![0x0A, 0x10, 0x1C, 0x00, 0x00, 0x03, 0x82, 0x40];
        assert_eq!(parse_xiaomi_mfg(&iot), XiaomiMfgAdvert::Unknown);
    }

    #[test]
    fn encodes_and_round_trips_xiaomi_mfg_lyra_discovery() {
        let trailer = [0xBC, 0x21, 0x01, 0x36];
        let offline = encode_xiaomi_mfg_lyra_discovery(
            [0xA3, 0x20, 0x54, 0xBD],
            None,
            None,
            "TestPC",
            &trailer,
        );
        assert_eq!(offline.len(), 17);
        assert_eq!(
            parse_xiaomi_mfg(&offline),
            XiaomiMfgAdvert::LyraDiscovery {
                flags_token: [0xA3, 0x20, 0x54, 0xBD],
                ip: None,
                port: None,
                device_name: "TestPC".to_owned(),
                trailer: trailer.to_vec(),
            }
        );

        let online = encode_xiaomi_mfg_lyra_discovery(
            [0xA3, 0x20, 0x54, 0xBD],
            Some(Ipv4Addr::new(192, 0, 2, 20)),
            Some(45_678),
            "TestPC",
            &trailer,
        );
        assert_eq!(online.len(), 23);
        assert_eq!(
            parse_xiaomi_mfg(&online),
            XiaomiMfgAdvert::LyraDiscovery {
                flags_token: [0xA3, 0xA0, 0x54, 0xBD],
                ip: Some(Ipv4Addr::new(192, 0, 2, 20)),
                port: Some(45_678),
                device_name: "TestPC".to_owned(),
                trailer: trailer.to_vec(),
            }
        );
    }

    #[test]
    fn formats_and_parses_ble_addresses() {
        let addr = 0xAA_BB_CC_DD_EE_FF_u64;
        assert_eq!(format_ble_address(addr), "AA:BB:CC:DD:EE:FF");
        assert_eq!(parse_ble_address("aa:bb:cc:dd:ee:ff"), Some(addr));
        assert_eq!(parse_ble_address("AA-BB-CC-DD-EE-FF"), Some(addr));
        assert_eq!(parse_ble_address("aabbccddeeff"), Some(addr));
        assert_eq!(parse_ble_address("AA:BB:CC"), None);
        assert_eq!(parse_ble_address("ZZ:BB:CC:DD:EE:FF"), None);
    }
}
