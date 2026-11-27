//! Authenticated records and fragment framing on the negotiated Lyra service socket.
//!
//! Two layers sit above secondary UDP/KCP:
//! 1. Outer `SocketPacket` transport encryption (`81 04 <u16 total_len> <nonce+ct+tag>`)
//!    keyed by `PortRequest.transport_key`.
//! 2. Inner `FragmentUtils` channel framing (`82 58 <u16 total> <u16 idx> <u16 count>
//!    <nonce+ct+tag>` when encrypted, or `82 78` when plaintext) keyed by
//!    `user_secret_key = SHA-256(KEY_AGREEMENT_SALT || initiator_random || responder_random)`.

use std::collections::BTreeMap;

use sha2::{Digest, Sha256};

use crate::logical_crypto::{KEY_AGREEMENT_SALT, RecordError, RecordKey};

const HEADER_LEN: usize = 4;
const PROTECTED_SOCKET_FRAME: [u8; 2] = [0x81, 0x04];

const FRAG_HEADER_LEN: usize = 8;
/// Socket fragment frame with per-channel AES-GCM encryption (`0x1882 | 0x4000`).
const FRAG_SOCKET_ENCRYPTED: [u8; 2] = [0x82, 0x58];
/// Socket fragment frame without inner encryption (`0x3882 | 0x4000`).
const FRAG_SOCKET_PLAIN: [u8; 2] = [0x82, 0x78];
/// Non-socket fragment frame with per-channel AES-GCM encryption (`0x1882`).
const FRAG_ENCRYPTED: [u8; 2] = [0x82, 0x18];
/// Non-socket fragment frame without inner encryption (`0x3882`).
const FRAG_PLAIN: [u8; 2] = [0x82, 0x38];
/// Per-fragment AES-GCM + header overhead (`8 + 12 + 16`).
const FRAG_ENCRYPTED_OVERHEAD: usize = FRAG_HEADER_LEN + 12 + 16;
/// Maximum number of fragments accepted in one reassembly.
const MAX_FRAGMENTS: usize = 512;

/// Failure encoding or decoding a service socket record or channel fragment.
#[derive(Debug, thiserror::Error)]
pub enum SocketRecordError {
    /// The frame marker or length is incompatible with a protected record.
    #[error("invalid protected service socket header")]
    Header,
    /// The payload is too large for a 16-bit framed socket record.
    #[error("service socket payload exceeds 16-bit frame limit")]
    TooLarge,
    /// The fragment header, index, or count is invalid.
    #[error("invalid channel fragment header")]
    Fragment,
    /// The record failed AES-GCM authentication or sealing.
    #[error(transparent)]
    Protection(#[from] RecordError),
}

/// Derives the 32-byte per-channel `user_secret_key` from the exchanged random values.
///
/// Matches `ChannelHandler::GenUserSecretKey`: `SHA-256(KEY_AGREEMENT_SALT ||
/// client_random || server_random)`.
#[must_use]
pub fn derive_user_key(initiator_random: &[u8], responder_random: &[u8]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(KEY_AGREEMENT_SALT);
    hasher.update(initiator_random);
    hasher.update(responder_random);
    hasher.finalize().into()
}

/// Seals a plaintext payload into an outer `81 04` service socket record.
pub fn seal(key: &RecordKey, plaintext: &[u8]) -> Result<Vec<u8>, SocketRecordError> {
    let body = key.seal(plaintext)?;
    let total = u16::try_from(HEADER_LEN + body.len()).map_err(|_| SocketRecordError::TooLarge)?;
    let mut frame = Vec::with_capacity(usize::from(total));
    frame.extend_from_slice(&PROTECTED_SOCKET_FRAME);
    frame.extend_from_slice(&total.to_be_bytes());
    frame.extend_from_slice(&body);
    Ok(frame)
}

/// Verifies a complete outer `81 04` service socket frame using its negotiated transport key.
pub fn open(key: &RecordKey, frame: &[u8]) -> Result<Vec<u8>, SocketRecordError> {
    let header = frame.get(..HEADER_LEN).ok_or(SocketRecordError::Header)?;
    if header[..2] != PROTECTED_SOCKET_FRAME
        || usize::from(u16::from_be_bytes([header[2], header[3]])) != frame.len()
    {
        return Err(SocketRecordError::Header);
    }
    Ok(key.open(&frame[HEADER_LEN..])?)
}

/// One decoded channel fragment before reassembly.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChannelFragment {
    /// Zero-based fragment index.
    pub index: u16,
    /// Total number of fragments in this logical message.
    pub total: u16,
    /// Plaintext fragment bytes.
    pub payload: Vec<u8>,
}

/// Splits a serialized `ChannelFrame` into one or more encrypted `82 58` socket fragments.
pub fn seal_channel_fragments(
    user_key: &RecordKey,
    channel_frame: &[u8],
    mtu: usize,
) -> Result<Vec<Vec<u8>>, SocketRecordError> {
    let max_chunk = mtu
        .min(usize::from(u16::MAX))
        .checked_sub(FRAG_ENCRYPTED_OVERHEAD)
        .filter(|size| *size > 0)
        .ok_or(SocketRecordError::Fragment)?;
    let chunks: Vec<&[u8]> = if channel_frame.is_empty() {
        vec![&[]]
    } else {
        channel_frame.chunks(max_chunk).collect()
    };
    let total = u16::try_from(chunks.len()).map_err(|_| SocketRecordError::TooLarge)?;
    let mut out = Vec::with_capacity(chunks.len());
    for (idx, chunk) in chunks.into_iter().enumerate() {
        let sealed = user_key.seal(chunk)?;
        let len = u16::try_from(FRAG_HEADER_LEN + sealed.len())
            .map_err(|_| SocketRecordError::TooLarge)?;
        let index = u16::try_from(idx).map_err(|_| SocketRecordError::TooLarge)?;
        let mut frame = Vec::with_capacity(usize::from(len));
        frame.extend_from_slice(&FRAG_SOCKET_ENCRYPTED);
        frame.extend_from_slice(&len.to_be_bytes());
        frame.extend_from_slice(&index.to_be_bytes());
        frame.extend_from_slice(&total.to_be_bytes());
        frame.extend_from_slice(&sealed);
        out.push(frame);
    }
    Ok(out)
}

/// Opens a single `82 58` / `82 18` (encrypted) or `82 78` / `82 38` (plaintext) fragment.
pub fn open_channel_fragment(
    user_key: &RecordKey,
    frame: &[u8],
) -> Result<ChannelFragment, SocketRecordError> {
    let header = frame
        .get(..FRAG_HEADER_LEN)
        .ok_or(SocketRecordError::Fragment)?;
    let magic = [header[0], header[1]];
    let encrypted = match magic {
        FRAG_SOCKET_ENCRYPTED | FRAG_ENCRYPTED => true,
        FRAG_SOCKET_PLAIN | FRAG_PLAIN => false,
        _ => return Err(SocketRecordError::Fragment),
    };
    let declared = usize::from(u16::from_be_bytes([header[2], header[3]]));
    if declared != frame.len() {
        return Err(SocketRecordError::Fragment);
    }
    let index = u16::from_be_bytes([header[4], header[5]]);
    let total = u16::from_be_bytes([header[6], header[7]]);
    if total == 0 || usize::from(total) > MAX_FRAGMENTS || index >= total {
        return Err(SocketRecordError::Fragment);
    }
    let body = &frame[FRAG_HEADER_LEN..];
    let payload = if encrypted {
        user_key.open(body)?
    } else {
        body.to_vec()
    };
    Ok(ChannelFragment {
        index,
        total,
        payload,
    })
}

/// Reassembles multi-fragment `82 58` / `82 78` channel frames in index order.
#[derive(Debug, Default)]
pub struct FragmentReassembler {
    expected_total: Option<u16>,
    parts: BTreeMap<u16, Vec<u8>>,
}

impl FragmentReassembler {
    /// Creates an empty reassembler.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Feeds one decoded fragment and returns the complete `ChannelFrame` bytes once ready.
    pub fn push(
        &mut self,
        fragment: ChannelFragment,
    ) -> Result<Option<Vec<u8>>, SocketRecordError> {
        if fragment.total == 1 {
            self.reset();
            return Ok(Some(fragment.payload));
        }
        if let Some(expected) = self.expected_total
            && expected != fragment.total
        {
            self.reset();
        }
        self.expected_total = Some(fragment.total);
        self.parts.insert(fragment.index, fragment.payload);
        if self.parts.len() < usize::from(fragment.total) {
            return Ok(None);
        }
        let mut out = Vec::new();
        for index in 0..fragment.total {
            let Some(part) = self.parts.remove(&index) else {
                self.reset();
                return Err(SocketRecordError::Fragment);
            };
            out.extend_from_slice(&part);
        }
        self.reset();
        Ok(Some(out))
    }

    /// Discards any partial fragments.
    pub fn reset(&mut self) {
        self.expected_total = None;
        self.parts.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn authenticates_the_sdk_socket_packet_with_a_synthetic_transport_key() {
        let mut record = [
            0x81, 0x04, 0x00, 0x36, 0x9e, 0x0b, 0x11, 0x4e, 0x2c, 0xf4, 0xa1, 0x1c, 0x03, 0x9f,
            0x1e, 0x3a, 0xfb, 0x72, 0x30, 0x73, 0xaa, 0xc0, 0xe4, 0x4a, 0x16, 0xf2, 0x16, 0x74,
            0xe6, 0xc6, 0x13, 0x89, 0xaf, 0x8e, 0xe0, 0x7a, 0xb4, 0x9a, 0x6f, 0x85, 0x13, 0x39,
            0x1c, 0x22, 0x18, 0x10, 0xba, 0x87, 0x5b, 0x51, 0x79, 0x08, 0xf9, 0x30,
        ];
        let key = RecordKey::new(&[0x42; 32]);
        assert_eq!(open(&key, &record).unwrap(), b"synthetic socket frame");
        assert!(matches!(
            open(&key, &record[..53]),
            Err(SocketRecordError::Header)
        ));
        record[53] ^= 1;
        assert!(matches!(
            open(&key, &record),
            Err(SocketRecordError::Protection(RecordError::Authentication))
        ));
    }

    #[test]
    fn seals_and_opens_socket_and_channel_fragments() {
        let transport_key = RecordKey::new(&[0x11; 32]);
        let user_key = RecordKey::new(&derive_user_key(&[0x22; 32], &[0x33; 32]));
        // A 134-byte ChannelFrame (108-byte TlvHandshake + 26-byte ChannelFrame wrapper)
        // must become a 170-byte (0x00aa) 82 58 fragment, matching the real capture.
        let payload = vec![0x5a; 134];
        let fragments = seal_channel_fragments(&user_key, &payload, 65_280).unwrap();
        assert_eq!(fragments.len(), 1);
        assert_eq!(fragments[0].len(), 0x00aa);
        assert_eq!(
            &fragments[0][..8],
            &[0x82, 0x58, 0x00, 0xaa, 0x00, 0x00, 0x00, 0x01]
        );

        let outer = seal(&transport_key, &fragments[0]).unwrap();
        let inner = open(&transport_key, &outer).unwrap();
        let frag = open_channel_fragment(&user_key, &inner).unwrap();
        let mut reassembler = FragmentReassembler::new();
        assert_eq!(reassembler.push(frag).unwrap(), Some(payload));
    }

    #[test]
    fn reassembles_multi_fragment_channel_frames() {
        let user_key = RecordKey::new(&[0x77; 32]);
        let payload: Vec<u8> = (0..1000).map(|i| u8::try_from(i % 251).unwrap()).collect();
        let fragments = seal_channel_fragments(&user_key, &payload, 300).unwrap();
        assert!(fragments.len() > 3);
        let mut reassembler = FragmentReassembler::new();
        let mut output = None;
        for raw in fragments.into_iter().rev() {
            let decoded = open_channel_fragment(&user_key, &raw).unwrap();
            output = reassembler.push(decoded).unwrap();
        }
        assert_eq!(output, Some(payload));
    }
}
