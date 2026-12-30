//! Platform-independent Xiaomi BLE service data. The host owns the radio.

use serde::{Deserialize, Serialize};
use std::net::Ipv4Addr;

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
}
