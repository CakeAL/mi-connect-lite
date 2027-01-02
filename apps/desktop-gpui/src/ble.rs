//! Passive Windows Bluetooth LE (`FC66`) advertisement scanner.
//!
//! Listens briefly with WinRT `BluetoothLEAdvertisementWatcher` for Xiaomi's
//! 16-bit Service Data (`AD Type 0x16`, UUID `0xFC66`) packets and feeds the
//! raw bytes through [`mc_ble::parse_fc66`] to produce unverified LAN hints
//! for [`mc_core::peers::plan_probes`]. Never pairs or connects over BLE; if
//! the host has no Bluetooth radio or BLE is disabled, returns an empty list.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use mc_ble::{BleHint, BleHintCache, DEFAULT_HINT_TTL_SECS};

/// BLE AD Type for "Service Data - 16-bit UUID".
const AD_TYPE_SERVICE_DATA_16: u8 = 0x16;
/// Xiaomi Lyra BLE 16-bit service UUID (`0xFC66`), little-endian on the wire.
const FC66_UUID_LE: [u8; 2] = [0x66, 0xFC];

/// Encodes a [`BleHint`] into a 24-byte `FC66` advertisement payload prefixed
/// with the little-endian `0xFC66` service UUID (`[0x66, 0xFC, ...]`).
#[must_use]
#[allow(dead_code)]
pub fn encode_service_data_section(hint: &BleHint) -> Option<Vec<u8>> {
    let payload = mc_ble::encode_fc66(hint)?;
    let mut section = Vec::with_capacity(2 + payload.len());
    section.extend_from_slice(&FC66_UUID_LE);
    section.extend_from_slice(&payload);
    Some(section)
}

/// Returns the canonical official Xiaomi Lyra BLE GATT UUIDs from `mc-ble`.
#[must_use]
#[allow(dead_code)]
pub fn gatt_uuids() -> mc_ble::transport::BleGattUuids {
    mc_ble::transport::BleGattUuids::official()
}

/// Extracts a [`BleHint`] from a single BLE `0x16` Service Data section payload
/// (`[uuid_lo, uuid_hi, service_data...]`).
#[must_use]
pub fn parse_service_data_section(data: &[u8]) -> Option<BleHint> {
    if data.len() < 2 || data[..2] != FC66_UUID_LE {
        return None;
    }
    mc_ble::parse_fc66(&data[2..])
}

/// Passively scans Windows BLE advertisements for `duration` and returns
/// deduplicated Xiaomi `FC66` hints (one per short DID).
#[must_use]
pub fn scan_fc66(duration: Duration) -> Vec<BleHint> {
    scan_fc66_winrt(duration).unwrap_or_default()
}

fn scan_fc66_winrt(duration: Duration) -> windows::core::Result<Vec<BleHint>> {
    use windows::Devices::Bluetooth::Advertisement::{
        BluetoothLEAdvertisementReceivedEventArgs, BluetoothLEAdvertisementWatcher,
        BluetoothLEScanningMode,
    };
    use windows::Foundation::TypedEventHandler;
    use windows::Storage::Streams::DataReader;

    let watcher = BluetoothLEAdvertisementWatcher::new()?;
    let _ = watcher.SetScanningMode(BluetoothLEScanningMode::Passive);

    let found: Arc<Mutex<BleHintCache>> =
        Arc::new(Mutex::new(BleHintCache::new(DEFAULT_HINT_TTL_SECS)));
    let started = Instant::now();
    let found_cb = Arc::clone(&found);

    let handler = TypedEventHandler::<
        BluetoothLEAdvertisementWatcher,
        BluetoothLEAdvertisementReceivedEventArgs,
    >::new(move |_sender, args| {
        let Some(args) = args.as_ref() else {
            return Ok(());
        };
        let Ok(adv) = args.Advertisement() else {
            return Ok(());
        };
        let Ok(sections) = adv.DataSections() else {
            return Ok(());
        };
        let count = sections.Size().unwrap_or(0);
        for idx in 0..count {
            let Ok(section) = sections.GetAt(idx) else {
                continue;
            };
            if section.DataType().unwrap_or(0) != AD_TYPE_SERVICE_DATA_16 {
                continue;
            }
            let Ok(buffer) = section.Data() else {
                continue;
            };
            let len = buffer.Length().unwrap_or(0) as usize;
            if len < 26 {
                continue;
            }
            let Ok(reader) = DataReader::FromBuffer(&buffer) else {
                continue;
            };
            let mut bytes = vec![0_u8; len];
            if reader.ReadBytes(&mut bytes).is_err() {
                continue;
            }
            if let Some(hint) = parse_service_data_section(&bytes)
                && let Ok(mut cache) = found_cb.lock()
            {
                cache.upsert(hint, started.elapsed().as_secs_f64());
            }
        }
        Ok(())
    });

    let token = watcher.Received(&handler)?;
    watcher.Start()?;
    std::thread::sleep(duration);
    let _ = watcher.Stop();
    let _ = watcher.RemoveReceived(token);

    let hints = found
        .lock()
        .map(|mut cache| cache.valid_sorted(started.elapsed().as_secs_f64()))
        .unwrap_or_default();
    Ok(hints)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::Ipv4Addr;

    #[test]
    fn extracts_fc66_hint_from_service_data_section() {
        let mut section = vec![0x66, 0xFC];
        let mut payload = [0_u8; 24];
        payload[..9].copy_from_slice(&[2, 0, 1, 0x28, 0xDD, 0x5F, 0xF0, 0xAF, 0x5F]);
        payload[18..24].copy_from_slice(&[192, 168, 1, 42, 0x8C, 0x17]);
        section.extend_from_slice(&payload);

        let hint = parse_service_data_section(&section).expect("valid FC66 section");
        assert_eq!(hint.did, "28DD5FF0");
        assert_eq!(hint.uid_hash_hex, "AF5F");
        assert_eq!(hint.ip, Ipv4Addr::new(192, 168, 1, 42));
        assert_eq!(hint.port, 0x8C17);
    }

    #[test]
    fn ignores_non_fc66_service_uuids() {
        let mut section = vec![0x95, 0xFE];
        section.extend_from_slice(&[2_u8; 24]);
        assert!(parse_service_data_section(&section).is_none());
        assert!(parse_service_data_section(&[0x66]).is_none());
    }
}
