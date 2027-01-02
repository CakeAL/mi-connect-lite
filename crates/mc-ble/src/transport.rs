//! Official Xiaomi Lyra BLE GATT UUIDs and `BleDataFormatter` wire framing.
//!
//! UUIDs and framing are verified from `XiaomiPCManager 6.0.2.47` (`micont_rtm.dll`):
//! - Advertising service data: `0000fc66-0000-1000-8000-00805f9b34fb` (`0xFC66`)
//! - GATT control service: `0000fcc0-0000-1000-8000-00805f9b34fb` (live `HyperOS` short `0xFCC0`;
//!   `0000fcc0-36a2-11ea-8467-484d7e99a198` also retained for reference)
//! - `00000001-09da-4bed-9652-f507366fcfc5`: Server Read / **Client Write** (`Write | WriteWithoutResponse`, `Plain`)
//! - `00000002-09da-4bed-9652-f507366fcfc5`: Server Write (Notify) / **Client Subscribe** (`Notify` + CCCD `0x2902`, `Plain`)
//! - Packet framing (`lyra::netbus::bluetooth::BleDataFormatter`):
//!   - `[0..2]`: magic `0x55AA` (big-endian)
//!   - `[2..4]`: `(total_length << 4) | (header_length & 0x0F)` (big-endian, `header_length = 8`)
//!   - `[4..6]`: `seq` (`u16` big-endian)
//!   - `[6]`: `index` (`u8`, 0-based chunk index)
//!   - `[7]`: flags (`bit 7 = first`, `bit 6 = last`, `bit 5 = has_crc`, `bits 4..2 = sub_type`, `bits 1..0 = packet_type`)
//!   - `[8..8+payload]`: chunk payload bytes
//!   - optional `[total_length-4..total_length]`: IEEE 802.3 CRC-32 (big-endian, poly `0xEDB88320`)

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

/// 128-bit UUID for Xiaomi Lyra passive `FC66` advertising service data.
pub const FC66_SERVICE_UUID: &str = "0000fc66-0000-1000-8000-00805f9b34fb";
/// Short-form 128-bit UUID for Xiaomi Lyra BLE GATT service (`0xFCC0`), exposed by live `HyperOS` phones.
pub const LYRA_GATT_SERVICE_UUID_SHORT: &str = "0000fcc0-0000-1000-8000-00805f9b34fb";
/// Full Xiaomi Lyra BLE GATT control service UUID.
pub const LYRA_GATT_SERVICE_UUID: &str = "0000fcc0-36a2-11ea-8467-484d7e99a198";
/// Xiaomi Lyra BLE GATT characteristic (`0001`): Server Read / **Client Write** (`Write | WriteWithoutResponse`, `Plain`).
pub const LYRA_GATT_CHAR_READ_UUID: &str = "00000001-09da-4bed-9652-f507366fcfc5";
/// Xiaomi Lyra BLE GATT characteristic (`0002`): Server Write (Notify) / **Client Subscribe** (`Notify` + CCCD `0x2902`, `Plain`).
pub const LYRA_GATT_CHAR_WRITE_UUID: &str = "00000002-09da-4bed-9652-f507366fcfc5";
/// Explicit role alias for [`LYRA_GATT_CHAR_READ_UUID`]: clients write frames to this characteristic.
pub const LYRA_GATT_CHAR_CLIENT_WRITE_UUID: &str = LYRA_GATT_CHAR_READ_UUID;
/// Explicit role alias for [`LYRA_GATT_CHAR_WRITE_UUID`]: servers notify frames on this characteristic.
pub const LYRA_GATT_CHAR_SERVER_NOTIFY_UUID: &str = LYRA_GATT_CHAR_WRITE_UUID;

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

/// Official `BleDataFormatter` packet magic (`0x55AA`, big-endian).
pub const BLE_FRAME_MAGIC: u16 = 0x55AA;
/// Fixed header length emitted by `BleDataFormatter`.
pub const BLE_FRAME_HEADER_LEN: usize = 8;
/// Optional trailing IEEE 802.3 CRC-32 length in bytes.
pub const BLE_FRAME_CRC_LEN: usize = 4;
/// Maximum wire packet length representable in the 12-bit `total_length` field (`4095`).
pub const BLE_MAX_PACKET_LEN: usize = 0x0FFF;
/// Minimum usable ATT payload size (BLE 4.0 default 23 - 3 ATT header = 20 bytes).
pub const MIN_ATT_PAYLOAD: usize = 20;
/// Maximum reassembled control message size allowed over BLE GATT (`64 KiB`).
pub const MAX_BLE_MESSAGE_BYTES: usize = 64 * 1024;
/// Maximum concurrent in-flight multi-chunk messages tracked by [`BleLinkFraming`].
const MAX_PENDING_MESSAGES: usize = 16;

/// Header flag bit: first fragment of a message.
pub const BLE_FLAG_FIRST: u8 = 0x80;
/// Header flag bit: last fragment of a message.
pub const BLE_FLAG_LAST: u8 = 0x40;
/// Header flag bit: trailing 4-byte IEEE 802.3 CRC-32 is present.
pub const BLE_FLAG_CRC: u8 = 0x20;

/// Errors returned by [`BleLinkFraming`] and packet helpers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BleFrameError {
    /// Packet is shorter than [`BLE_FRAME_HEADER_LEN`] or declared `total_length`.
    Truncated,
    /// Packet magic did not match [`BLE_FRAME_MAGIC`] (`0x55AA`).
    BadMagic,
    /// Header length nibble is smaller than [`BLE_FRAME_HEADER_LEN`].
    BadHeaderLength,
    /// Declared `total_length` is smaller than header (+ CRC when enabled) or exceeds `0x0FFF`.
    LengthMismatch,
    /// Trailing IEEE 802.3 CRC-32 check failed.
    CrcMismatch,
    /// Chunk metadata is inconsistent (e.g. duplicate contradictory `last_index` or overflow).
    InvalidBounds,
    /// Reassembled payload exceeds [`MAX_BLE_MESSAGE_BYTES`] or requires more than 256 chunks.
    PayloadTooLarge,
}

impl std::fmt::Display for BleFrameError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Truncated => f.write_str("BLE packet shorter than header or declared length"),
            Self::BadMagic => f.write_str("invalid BLE packet magic (expected 0x55AA)"),
            Self::BadHeaderLength => f.write_str("invalid BLE packet header length"),
            Self::LengthMismatch => f.write_str("inconsistent BLE packet total length"),
            Self::CrcMismatch => f.write_str("BLE packet CRC-32 mismatch"),
            Self::InvalidBounds => f.write_str("invalid BLE fragment metadata"),
            Self::PayloadTooLarge => f.write_str("BLE message exceeds 64 KiB or 256-chunk limit"),
        }
    }
}

impl std::error::Error for BleFrameError {}

/// Decoded 8-byte `BleDataFormatter` header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BleFrameHeader {
    /// Total wire packet length including header and optional CRC-32.
    pub total_length: u16,
    /// Header length in bytes (`8` for current protocol).
    pub header_length: u8,
    /// Message sequence number (`u16` big-endian).
    pub seq: u16,
    /// Zero-based fragment index (`u8`).
    pub index: u8,
    /// Whether this fragment is the first fragment of the message.
    pub first: bool,
    /// Whether this fragment is the last fragment of the message.
    pub last: bool,
    /// Whether a 4-byte big-endian IEEE 802.3 CRC-32 trailer is appended.
    pub has_crc: bool,
    /// Sub-type field (`flags` bits `4..=2`, 0..=7).
    pub sub_type: u8,
    /// Packet type field (`flags` bits `1..=0`, 0..=3).
    pub packet_type: u8,
}

/// Computes the standard IEEE 802.3 CRC-32 (reflected polynomial `0xEDB8_8320`).
#[must_use]
pub fn ieee_crc32(data: &[u8]) -> u32 {
    let mut crc = !0_u32;
    for &byte in data {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

/// Encodes one `BleDataFormatter` wire packet from `header` and `payload`.
pub fn encode_ble_packet(
    header: &BleFrameHeader,
    payload: &[u8],
) -> Result<Vec<u8>, BleFrameError> {
    let header_len = usize::from(header.header_length);
    if !(BLE_FRAME_HEADER_LEN..=0x0F).contains(&header_len) {
        return Err(BleFrameError::BadHeaderLength);
    }
    let crc_len = if header.has_crc { BLE_FRAME_CRC_LEN } else { 0 };
    let total_len = header_len
        .checked_add(payload.len())
        .and_then(|n| n.checked_add(crc_len))
        .ok_or(BleFrameError::LengthMismatch)?;
    if total_len > BLE_MAX_PACKET_LEN {
        return Err(BleFrameError::LengthMismatch);
    }
    let total_u16 = u16::try_from(total_len).map_err(|_| BleFrameError::LengthMismatch)?;
    let len_word = (total_u16 << 4) | u16::from(header.header_length & 0x0F);

    let mut flags = (header.packet_type & 0x03) | ((header.sub_type & 0x07) << 2);
    if header.first {
        flags |= BLE_FLAG_FIRST;
    }
    if header.last {
        flags |= BLE_FLAG_LAST;
    }
    if header.has_crc {
        flags |= BLE_FLAG_CRC;
    }

    let mut out = Vec::with_capacity(total_len);
    out.extend_from_slice(&BLE_FRAME_MAGIC.to_be_bytes());
    out.extend_from_slice(&len_word.to_be_bytes());
    out.extend_from_slice(&header.seq.to_be_bytes());
    out.push(header.index);
    out.push(flags);
    out.resize(header_len, 0);
    out.extend_from_slice(payload);
    if header.has_crc {
        let crc = ieee_crc32(&out);
        out.extend_from_slice(&crc.to_be_bytes());
    }
    Ok(out)
}

/// Decodes and validates one `BleDataFormatter` wire packet, returning its header and payload slice.
pub fn decode_ble_packet(frame: &[u8]) -> Result<(BleFrameHeader, &[u8]), BleFrameError> {
    if frame.len() < BLE_FRAME_HEADER_LEN {
        return Err(BleFrameError::Truncated);
    }
    let magic = u16::from_be_bytes([frame[0], frame[1]]);
    if magic != BLE_FRAME_MAGIC {
        return Err(BleFrameError::BadMagic);
    }
    let len_word = u16::from_be_bytes([frame[2], frame[3]]);
    let total_length = len_word >> 4;
    let header_length =
        u8::try_from(len_word & 0x0F).map_err(|_| BleFrameError::BadHeaderLength)?;
    let hdr_len = usize::from(header_length);
    let total_len = usize::from(total_length);
    if hdr_len < BLE_FRAME_HEADER_LEN {
        return Err(BleFrameError::BadHeaderLength);
    }
    if frame.len() < total_len {
        return Err(BleFrameError::Truncated);
    }
    let seq = u16::from_be_bytes([frame[4], frame[5]]);
    let index = frame[6];
    let flags = frame[7];
    let first = (flags & BLE_FLAG_FIRST) != 0;
    let last = (flags & BLE_FLAG_LAST) != 0;
    let has_crc = (flags & BLE_FLAG_CRC) != 0;
    let sub_type = (flags >> 2) & 0x07;
    let packet_type = flags & 0x03;

    let crc_len = if has_crc { BLE_FRAME_CRC_LEN } else { 0 };
    let min_total = hdr_len
        .checked_add(crc_len)
        .ok_or(BleFrameError::LengthMismatch)?;
    if total_len < min_total {
        return Err(BleFrameError::LengthMismatch);
    }
    let payload_end = total_len - crc_len;
    if has_crc {
        let computed = ieee_crc32(&frame[..payload_end]);
        let expected = u32::from_be_bytes([
            frame[payload_end],
            frame[payload_end + 1],
            frame[payload_end + 2],
            frame[payload_end + 3],
        ]);
        if computed != expected {
            return Err(BleFrameError::CrcMismatch);
        }
    }
    Ok((
        BleFrameHeader {
            total_length,
            header_length,
            seq,
            index,
            first,
            last,
            has_crc,
            sub_type,
            packet_type,
        },
        &frame[hdr_len..payload_end],
    ))
}

/// Segments and reassembles Lyra control messages using the official `0x55AA` framing.
#[derive(Debug)]
pub struct BleLinkFraming {
    next_seq: u16,
    use_crc: bool,
    pending_order: u64,
    pending: HashMap<u16, PendingMessage>,
}

impl Default for BleLinkFraming {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Debug)]
struct PendingMessage {
    inserted_at: u64,
    chunks: HashMap<u8, Vec<u8>>,
    last_index: Option<u8>,
    total_bytes: usize,
}

impl BleLinkFraming {
    /// Creates a framing state machine with IEEE 802.3 CRC-32 enabled by default.
    #[must_use]
    pub fn new() -> Self {
        Self::with_crc(true)
    }

    /// Creates a framing state machine with explicit CRC-32 trailer control.
    #[must_use]
    pub fn with_crc(use_crc: bool) -> Self {
        Self {
            next_seq: 0,
            use_crc,
            pending_order: 0,
            pending: HashMap::new(),
        }
    }

    /// Splits `payload` into `0x55AA`-framed ATT packets respecting `max_att_payload`.
    ///
    /// Returns `Err(BleFrameError::PayloadTooLarge)` if `payload` exceeds `64 KiB` or
    /// requires more than 256 fragments (`index: u8`).
    pub fn segment(
        &mut self,
        payload: &[u8],
        max_att_payload: usize,
    ) -> Result<Vec<Vec<u8>>, BleFrameError> {
        if payload.len() > MAX_BLE_MESSAGE_BYTES {
            return Err(BleFrameError::PayloadTooLarge);
        }
        let crc_len = if self.use_crc { BLE_FRAME_CRC_LEN } else { 0 };
        let overhead = BLE_FRAME_HEADER_LEN + crc_len;
        let pkt_cap = max_att_payload.clamp(MIN_ATT_PAYLOAD, BLE_MAX_PACKET_LEN);
        let chunk_cap = pkt_cap.saturating_sub(overhead).max(1);
        let total = payload.len().max(1).div_ceil(chunk_cap);
        if total > 256 {
            return Err(BleFrameError::PayloadTooLarge);
        }

        let seq = self.next_seq;
        self.next_seq = self.next_seq.wrapping_add(1);

        let mut frames = Vec::with_capacity(total);
        if payload.is_empty() {
            let hdr = BleFrameHeader {
                total_length: 0,
                header_length: u8::try_from(BLE_FRAME_HEADER_LEN).expect("8 fits in u8"),
                seq,
                index: 0,
                first: true,
                last: true,
                has_crc: self.use_crc,
                sub_type: 0,
                packet_type: 0,
            };
            frames.push(encode_ble_packet(&hdr, &[])?);
            return Ok(frames);
        }

        for (idx, chunk) in payload.chunks(chunk_cap).enumerate() {
            let index = u8::try_from(idx).map_err(|_| BleFrameError::PayloadTooLarge)?;
            let hdr = BleFrameHeader {
                total_length: 0,
                header_length: u8::try_from(BLE_FRAME_HEADER_LEN).expect("8 fits in u8"),
                seq,
                index,
                first: idx == 0,
                last: idx + 1 == total,
                has_crc: self.use_crc,
                sub_type: 0,
                packet_type: 0,
            };
            frames.push(encode_ble_packet(&hdr, chunk)?);
        }
        Ok(frames)
    }

    /// Feeds one received `0x55AA` packet and returns the full message once all fragments arrive.
    pub fn push_frame(&mut self, frame: &[u8]) -> Result<Option<Vec<u8>>, BleFrameError> {
        let (header, body) = decode_ble_packet(frame)?;
        if header.first && header.last {
            if body.len() > MAX_BLE_MESSAGE_BYTES {
                return Err(BleFrameError::PayloadTooLarge);
            }
            return Ok(Some(body.to_vec()));
        }

        if !self.pending.contains_key(&header.seq)
            && self.pending.len() >= MAX_PENDING_MESSAGES
            && let Some(oldest_seq) = self
                .pending
                .iter()
                .min_by_key(|(_, msg)| msg.inserted_at)
                .map(|(&seq, _)| seq)
        {
            self.pending.remove(&oldest_seq);
        }
        self.pending_order = self.pending_order.wrapping_add(1);
        let order = self.pending_order;
        let entry = self
            .pending
            .entry(header.seq)
            .or_insert_with(|| PendingMessage {
                inserted_at: order,
                chunks: HashMap::new(),
                last_index: None,
                total_bytes: 0,
            });

        if header.last {
            if let Some(existing) = entry.last_index
                && existing != header.index
            {
                self.pending.remove(&header.seq);
                return Err(BleFrameError::InvalidBounds);
            }
            entry.last_index = Some(header.index);
        }

        if !entry.chunks.contains_key(&header.index) {
            let next_bytes = entry
                .total_bytes
                .checked_add(body.len())
                .ok_or(BleFrameError::PayloadTooLarge)?;
            if next_bytes > MAX_BLE_MESSAGE_BYTES {
                self.pending.remove(&header.seq);
                return Err(BleFrameError::PayloadTooLarge);
            }
            entry.chunks.insert(header.index, body.to_vec());
            entry.total_bytes = next_bytes;
        }

        if let Some(last_idx) = entry.last_index {
            let expected = usize::from(last_idx) + 1;
            if entry.chunks.len() == expected
                && (0..=last_idx).all(|idx| entry.chunks.contains_key(&idx))
            {
                let mut done = self.pending.remove(&header.seq).expect("entry exists");
                let mut out = Vec::with_capacity(done.total_bytes);
                for idx in 0..=last_idx {
                    if let Some(chunk) = done.chunks.remove(&idx) {
                        out.extend_from_slice(&chunk);
                    }
                }
                return Ok(Some(out));
            }
        }
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ieee_crc32_matches_standard_vector() {
        assert_eq!(ieee_crc32(b"123456789"), 0xCBF4_3926);
    }

    #[test]
    fn single_and_multi_chunk_headers_match_official_55aa_layout() {
        let mut tx = BleLinkFraming::new();
        let single = tx.segment(b"hi", 64).expect("single segment");
        assert_eq!(single.len(), 1);
        let pkt = &single[0];
        // total = 8 header + 2 payload + 4 crc = 14 (0x000E) -> len word = (14 << 4) | 8 = 0x00E8
        assert_eq!(
            &pkt[..8],
            &[
                0x55,
                0xAA,
                0x00,
                0xE8,
                0x00,
                0x00,
                0x00,
                BLE_FLAG_FIRST | BLE_FLAG_LAST | BLE_FLAG_CRC, // 0xE0
            ]
        );
        assert_eq!(pkt.len(), 14);

        let payload: Vec<u8> = (0..25_u8).collect();
        let frames = tx.segment(&payload, 20).expect("multi segment");
        // chunk_cap = 20 - 12 = 8 -> 4 chunks (8, 8, 8, 1)
        assert_eq!(frames.len(), 4);
        assert_eq!(frames[0][7], BLE_FLAG_FIRST | BLE_FLAG_CRC); // 0xA0
        assert_eq!(frames[1][7], BLE_FLAG_CRC); // 0x20
        assert_eq!(frames[2][7], BLE_FLAG_CRC); // 0x20
        assert_eq!(frames[3][7], BLE_FLAG_LAST | BLE_FLAG_CRC); // 0x60
        assert_eq!(u16::from_be_bytes([frames[0][4], frames[0][5]]), 1);
    }

    #[test]
    fn segments_and_reassembles_out_of_order_and_deduplicates_chunks() {
        let mut tx = BleLinkFraming::new();
        let mut rx = BleLinkFraming::new();
        let payload: Vec<u8> = (0..180_u8).collect();
        let frames = tx.segment(&payload, 24).expect("segment");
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
    fn supports_no_crc_mode() {
        let mut tx = BleLinkFraming::with_crc(false);
        let mut rx = BleLinkFraming::with_crc(false);
        let frames = tx.segment(b"plain", 20).expect("segment");
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0][7], BLE_FLAG_FIRST | BLE_FLAG_LAST); // 0xC0
        assert_eq!(
            rx.push_frame(&frames[0]).unwrap().as_deref(),
            Some(b"plain".as_slice())
        );
    }

    #[test]
    fn rejects_corrupt_bad_magic_and_oversized_frames() {
        let mut framing = BleLinkFraming::new();
        assert_eq!(framing.push_frame(&[1, 2]), Err(BleFrameError::Truncated));
        assert_eq!(
            framing.push_frame(&[0x10, 0x00, 0x00, 0x88, 0, 0, 0, 0xC0]),
            Err(BleFrameError::BadMagic)
        );
        let mut frame = framing.segment(b"ok", 64).unwrap().pop().unwrap();
        let last = frame.len() - 1;
        frame[last] ^= 0x01;
        assert_eq!(framing.push_frame(&frame), Err(BleFrameError::CrcMismatch));

        let huge = vec![0_u8; MAX_BLE_MESSAGE_BYTES + 1];
        assert_eq!(
            framing.segment(&huge, 244),
            Err(BleFrameError::PayloadTooLarge)
        );
    }
}
