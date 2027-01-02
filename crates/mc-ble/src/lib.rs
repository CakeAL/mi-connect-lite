//! Platform-independent Xiaomi BLE service data. The host owns the radio.

use std::collections::HashMap;
use std::net::Ipv4Addr;

use serde::{Deserialize, Serialize};

pub mod transport;

/// Default TTL (in seconds) for cached `FC66` discovery hints.
pub const DEFAULT_HINT_TTL_SECS: f64 = 120.0;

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
}
