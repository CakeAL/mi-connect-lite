//! Official Xiaomi Lyra BLE GATT UUIDs and ATT MTU segmentation/reassembly.
//!
//! UUIDs are verified from `XiaomiPCManager 6.0.2.47` (`micont_rtm.dll`):
//! - Advertising service data: `0000fc66-0000-1000-8000-00805f9b34fb` (`0xFC66`)
//! - GATT control service: `0000fcc0-36a2-11ea-8467-484d7e99a198` (short `0xFCC0`)
//! - Read/Notify characteristic: `00000001-09da-4bed-9652-f507366fcfc5`
//! - Write characteristic: `00000002-09da-4bed-9652-f507366fcfc5`

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

/// 128-bit UUID for Xiaomi Lyra passive `FC66` advertisement service data.
pub const FC66_SERVICE_UUID: &str = "0000fc66-0000-1000-8000-00805f9b34fb";
/// Short-form 128-bit UUID for Xiaomi Lyra BLE GATT service (`0xFCC0`).
pub const LYRA_GATT_SERVICE_UUID_SHORT: &str = "0000fcc0-0000-1000-8000-00805f9b34fb";
/// Full Xiaomi Lyra BLE GATT control service UUID.
pub const LYRA_GATT_SERVICE_UUID: &str = "0000fcc0-36a2-11ea-8467-484d7e99a198";
/// Xiaomi Lyra BLE GATT Read / Notify characteristic UUID.
pub const LYRA_GATT_CHAR_READ_UUID: &str = "00000001-09da-4bed-9652-f507366fcfc5";
/// Xiaomi Lyra BLE GATT Write characteristic UUID.
pub const LYRA_GATT_CHAR_WRITE_UUID: &str = "00000002-09da-4bed-9652-f507366fcfc5";

/// Canonical bundle of official BLE GATT UUIDs exported over FFI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BleGattUuids {
    /// Passive `FC66` advertising service data UUID.
    pub fc66_service_uuid: String,
    /// Short-form `0xFCC0` GATT service UUID.
    pub gatt_service_uuid_short: String,
    /// Full Lyra GATT service UUID.
    pub gatt_service_uuid: String,
    /// Read/Notify characteristic UUID.
    pub read_characteristic_uuid: String,
    /// Write characteristic UUID.
    pub write_characteristic_uuid: String,
}

impl BleGattUuids {
    /// Returns the official Xiaomi Lyra BLE UUID set.
    #[must_use]
    pub fn official() -> Self {
        Self {
            fc66_service_uuid: FC66_SERVICE_UUID.to_owned(),
            gatt_service_uuid_short: LYRA_GATT_SERVICE_UUID_SHORT.to_owned(),
            gatt_service_uuid: LYRA_GATT_SERVICE_UUID.to_owned(),
            read_characteristic_uuid: LYRA_GATT_CHAR_READ_UUID.to_owned(),
            write_characteristic_uuid: LYRA_GATT_CHAR_WRITE_UUID.to_owned(),
        }
    }
}

/// Fixed framing header bytes per ATT packet: `[version_flags, seq, total_chunks, chunk_idx]`.
pub const BLE_FRAME_HEADER_LEN: usize = 4;
/// Minimum usable ATT payload size (BLE 4.0 default 23 - 3 ATT header = 20 bytes).
pub const MIN_ATT_PAYLOAD: usize = 20;
/// Maximum reassembled control message size allowed over BLE GATT (`64 KiB`).
pub const MAX_BLE_MESSAGE_BYTES: usize = 64 * 1024;
/// Current framing version nibble.
const FRAME_VERSION: u8 = 0x10;

/// Errors returned by [`BleLinkFraming`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BleFrameError {
    /// Packet is shorter than [`BLE_FRAME_HEADER_LEN`].
    Truncated,
    /// Frame header version does not match.
    BadVersion,
    /// Chunk metadata is inconsistent (`total == 0` or `index >= total`).
    InvalidBounds,
    /// Reassembled payload exceeds [`MAX_BLE_MESSAGE_BYTES`].
    PayloadTooLarge,
}

impl std::fmt::Display for BleFrameError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Truncated => f.write_str("BLE frame shorter than 4-byte header"),
            Self::BadVersion => f.write_str("unsupported BLE frame version"),
            Self::InvalidBounds => f.write_str("invalid BLE frame chunk bounds"),
            Self::PayloadTooLarge => f.write_str("BLE message exceeds 64 KiB safety limit"),
        }
    }
}

impl std::error::Error for BleFrameError {}

/// Segments and reassembles Lyra control messages across arbitrary BLE ATT MTUs.
#[derive(Debug, Default)]
pub struct BleLinkFraming {
    next_seq: u8,
    pending: HashMap<u8, PendingMessage>,
}

#[derive(Debug)]
struct PendingMessage {
    total_chunks: usize,
    chunks: Vec<Option<Vec<u8>>>,
    received: usize,
    total_bytes: usize,
}

impl BleLinkFraming {
    /// Creates a fresh framing state machine.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Splits `payload` into ATT-sized frames respecting `max_att_payload` (clamped to `>= 20`).
    ///
    /// Returns `Err(BleFrameError::PayloadTooLarge)` if `payload` exceeds `64 KiB` or
    /// requires more than 255 chunks.
    pub fn segment(
        &mut self,
        payload: &[u8],
        max_att_payload: usize,
    ) -> Result<Vec<Vec<u8>>, BleFrameError> {
        if payload.len() > MAX_BLE_MESSAGE_BYTES {
            return Err(BleFrameError::PayloadTooLarge);
        }
        let mtu = max_att_payload.max(MIN_ATT_PAYLOAD);
        let chunk_cap = mtu.saturating_sub(BLE_FRAME_HEADER_LEN).max(1);
        let total = payload.len().max(1).div_ceil(chunk_cap);
        let total_u8 = u8::try_from(total).map_err(|_| BleFrameError::PayloadTooLarge)?;
        let seq = self.next_seq;
        self.next_seq = self.next_seq.wrapping_add(1);

        let mut frames = Vec::with_capacity(total);
        if payload.is_empty() {
            frames.push(vec![FRAME_VERSION, seq, 1, 0]);
            return Ok(frames);
        }
        for (idx, chunk) in payload.chunks(chunk_cap).enumerate() {
            let idx_u8 = u8::try_from(idx).map_err(|_| BleFrameError::PayloadTooLarge)?;
            let mut frame = Vec::with_capacity(BLE_FRAME_HEADER_LEN + chunk.len());
            frame.extend_from_slice(&[FRAME_VERSION, seq, total_u8, idx_u8]);
            frame.extend_from_slice(chunk);
            frames.push(frame);
        }
        Ok(frames)
    }

    /// Feeds one received ATT frame and returns the complete message once all chunks arrive.
    pub fn push_frame(&mut self, frame: &[u8]) -> Result<Option<Vec<u8>>, BleFrameError> {
        if frame.len() < BLE_FRAME_HEADER_LEN {
            return Err(BleFrameError::Truncated);
        }
        if frame[0] & 0xF0 != FRAME_VERSION {
            return Err(BleFrameError::BadVersion);
        }
        let seq = frame[1];
        let total = usize::from(frame[2]);
        let idx = usize::from(frame[3]);
        if total == 0 || idx >= total {
            return Err(BleFrameError::InvalidBounds);
        }
        let body = &frame[BLE_FRAME_HEADER_LEN..];
        if total == 1 {
            if body.len() > MAX_BLE_MESSAGE_BYTES {
                return Err(BleFrameError::PayloadTooLarge);
            }
            return Ok(Some(body.to_vec()));
        }

        let entry = self.pending.entry(seq).or_insert_with(|| PendingMessage {
            total_chunks: total,
            chunks: vec![None; total],
            received: 0,
            total_bytes: 0,
        });
        if entry.total_chunks != total {
            self.pending.remove(&seq);
            return Err(BleFrameError::InvalidBounds);
        }
        if entry.chunks[idx].is_none() {
            let next_bytes = entry
                .total_bytes
                .checked_add(body.len())
                .ok_or(BleFrameError::PayloadTooLarge)?;
            if next_bytes > MAX_BLE_MESSAGE_BYTES {
                self.pending.remove(&seq);
                return Err(BleFrameError::PayloadTooLarge);
            }
            entry.chunks[idx] = Some(body.to_vec());
            entry.received += 1;
            entry.total_bytes = next_bytes;
        }
        if entry.received == entry.total_chunks {
            let done = self.pending.remove(&seq).expect("entry exists");
            let mut out = Vec::with_capacity(done.total_bytes);
            for chunk in done.chunks.into_iter().flatten() {
                out.extend_from_slice(&chunk);
            }
            return Ok(Some(out));
        }
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn segments_and_reassembles_out_of_order_and_deduplicates_chunks() {
        let mut tx = BleLinkFraming::new();
        let mut rx = BleLinkFraming::new();
        let payload: Vec<u8> = (0..180_u8).collect();
        let frames = tx.segment(&payload, 20).expect("segment");
        assert!(frames.len() > 8);

        assert_eq!(rx.push_frame(&frames[1]).unwrap(), None);
        // Duplicate chunk ignored safely.
        assert_eq!(rx.push_frame(&frames[1]).unwrap(), None);
        assert_eq!(rx.push_frame(&frames[0]).unwrap(), None);
        let mut completed = None;
        for f in &frames[2..] {
            completed = rx.push_frame(f).unwrap();
        }
        assert_eq!(completed.as_deref(), Some(payload.as_slice()));
    }

    #[test]
    fn rejects_corrupt_and_oversized_frames() {
        let mut framing = BleLinkFraming::new();
        assert_eq!(framing.push_frame(&[1, 2]), Err(BleFrameError::Truncated));
        assert_eq!(
            framing.push_frame(&[0x20, 0, 1, 0]),
            Err(BleFrameError::BadVersion)
        );
        assert_eq!(
            framing.push_frame(&[FRAME_VERSION, 0, 0, 0]),
            Err(BleFrameError::InvalidBounds)
        );
        let huge = vec![0_u8; MAX_BLE_MESSAGE_BYTES + 1];
        assert_eq!(
            framing.segment(&huge, 244),
            Err(BleFrameError::PayloadTooLarge)
        );
    }
}
