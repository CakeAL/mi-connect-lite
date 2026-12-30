//! The message envelope lyra carries inside KCP segments.
//!
//! Every KCP push captured between the phone and the vendor app starts with the
//! same four bytes:
//!
//! ```text
//! 09 04 00 14 | 12 0e 12 0c 10 04 32 08 08 ce b5 cc a2 01 10 01
//! 29 04 00 31 | 02 01 97 af 2c f3 ... (45 more bytes)
//! ^  ^  ^^^^^    ^
//! |  |  length   body
//! |  version
//! kind
//! ```
//!
//! * `kind` — what the message is. `9` is a small fixed-shape message that both
//!   ends send every ten seconds; `41` carries an encrypted body.
//! * `version` — `4` in every capture.
//! * `length` — big-endian `u16` covering the whole envelope **including** these
//!   four bytes, so it always equals the KCP payload length.
//!
//! The body of kind `9` decodes as nested protobuf: field 2, then again field 2,
//! then a message with field 2 (`4`) and field 6 holding the counter and a flag.
//! [`keepalive_counter`] pulls that counter out, both because it is the only
//! decoded body so far and because it is what proves the nesting is real.

use mc_proto::pb;

/// Envelope header length.
pub const HEADER_LEN: usize = 4;

/// Envelope version seen in every capture.
pub const VERSION: u8 = 4;

/// Kind of the small periodic message both ends send.
pub const KIND_KEEPALIVE: u8 = 9;

/// Networking envelope with a logical slot and a protected Mesh payload.
pub const KIND_NETWORKING: u8 = 33;

/// SDK envelope with a logical slot, encryption flag and payload.
pub const KIND_ENCRYPTED: u8 = 41;

/// Something that went wrong reading an envelope.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum EnvelopeError {
    /// Fewer than [`HEADER_LEN`] bytes were available.
    #[error("envelope needs {HEADER_LEN} bytes, only {0} present")]
    Short(usize),
    /// The declared length ran past the end of the buffer.
    #[error("envelope claims {claimed} bytes but only {available} remain")]
    Truncated {
        /// Bytes the header declared.
        claimed: usize,
        /// Bytes actually present.
        available: usize,
    },
    /// The declared length was smaller than the header itself.
    #[error("envelope length {0} is shorter than its own header")]
    BadLength(usize),
}

/// One link-layer message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Envelope {
    /// What the message is.
    pub kind: u8,
    /// Envelope version.
    pub version: u8,
    /// Everything after the header.
    pub body: Vec<u8>,
}

impl Envelope {
    /// Builds an envelope around a body.
    #[must_use]
    pub fn new(kind: u8, body: Vec<u8>) -> Self {
        Self {
            kind,
            version: VERSION,
            body,
        }
    }

    /// Total encoded length.
    #[must_use]
    pub fn encoded_len(&self) -> usize {
        HEADER_LEN + self.body.len()
    }

    /// Encodes the envelope.
    #[must_use]
    pub fn to_vec(&self) -> Vec<u8> {
        let total = self.encoded_len();
        let mut out = Vec::with_capacity(total);
        out.push(self.kind);
        out.push(self.version);
        out.extend_from_slice(&u16::try_from(total).unwrap_or(u16::MAX).to_be_bytes());
        out.extend_from_slice(&self.body);
        out
    }

    /// Reads only the four-byte envelope header.
    ///
    /// Needed for messages split across KCP segments: every fragment but the head
    /// starts mid-message, and even the head declares a total larger than itself,
    /// so [`Envelope::parse`] cannot be used to recognise them.
    #[must_use]
    pub fn peek_header(input: &[u8]) -> Option<(u8, u8, usize)> {
        if input.len() < HEADER_LEN {
            return None;
        }
        Some((
            input[0],
            input[1],
            usize::from(u16::from_be_bytes([input[2], input[3]])),
        ))
    }

    /// Reads one envelope from the front of `input`.
    ///
    /// Returns the envelope and how many bytes it consumed.
    pub fn parse(input: &[u8]) -> Result<(Self, usize), EnvelopeError> {
        if input.len() < HEADER_LEN {
            return Err(EnvelopeError::Short(input.len()));
        }
        let kind = input[0];
        let version = input[1];
        let total = usize::from(u16::from_be_bytes([input[2], input[3]]));
        if total < HEADER_LEN {
            return Err(EnvelopeError::BadLength(total));
        }
        if total > input.len() {
            return Err(EnvelopeError::Truncated {
                claimed: total,
                available: input.len(),
            });
        }
        Ok((
            Self {
                kind,
                version,
                body: input[HEADER_LEN..total].to_vec(),
            },
            total,
        ))
    }
}

/// Why a keepalive body could not be read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum KeepaliveError {
    /// The nesting did not match what has been observed.
    #[error("keepalive body does not have the expected shape")]
    Shape,
    /// A length-delimited field was not valid protobuf.
    #[error("keepalive body is not valid protobuf")]
    Protobuf,
}

/// A decoded keepalive message.
///
/// Two variants appear in the captures. Variant `4` carries this side's counter
/// in inner field 6; variant `5` carries it in inner field 7 and additionally
/// echoes the peer's counter in a field 3 inside that counter message. Both were sent seconds apart by
/// the same two devices, so the variant looks like a request/response pair.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Keepalive {
    /// Which variant this message is.
    pub variant: u64,
    /// This side's counter.
    pub counter: u64,
    /// The peer's counter, echoed back by variant `5`.
    pub echoed: Option<u64>,
}

/// Where the counter message sits depends on the variant.
const COUNTER_FIELDS: [u32; 2] = [6, 7];

/// Decodes a keepalive body.
pub fn parse_keepalive(body: &[u8]) -> Result<Keepalive, KeepaliveError> {
    let outer = pb::decode(body).map_err(|_| KeepaliveError::Protobuf)?;
    let level_one = pb::bytes(&outer, 2).ok_or(KeepaliveError::Shape)?;
    let level_one = pb::decode(level_one).map_err(|_| KeepaliveError::Protobuf)?;
    let level_two = pb::bytes(&level_one, 2).ok_or(KeepaliveError::Shape)?;
    let level_two = pb::decode(level_two).map_err(|_| KeepaliveError::Protobuf)?;

    let variant = pb::varint(&level_two, 2).ok_or(KeepaliveError::Shape)?;
    let counter_body = COUNTER_FIELDS
        .iter()
        .find_map(|field| pb::bytes(&level_two, *field))
        .ok_or(KeepaliveError::Shape)?;
    let counter_body = pb::decode(counter_body).map_err(|_| KeepaliveError::Protobuf)?;
    let counter = pb::varint(&counter_body, 1).ok_or(KeepaliveError::Shape)?;

    Ok(Keepalive {
        variant,
        counter,
        // The echo lives inside the counter message, not beside it.
        echoed: pb::varint(&counter_body, 3),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Captured from the phone: a variant-4 keepalive.
    const KEEPALIVE_A: &str = "09040014120e120c1004320808ceb5cca2011001";

    /// Captured from the vendor app: a variant-5 keepalive, which echoes.
    const KEEPALIVE_B: &str = "0904001a1214121210053a0e08f4d5b28201100118ceb5cca201";

    /// Captured from the phone: an encrypted message.
    const ENCRYPTED: &str = "2904002d02017385499a762a6d545e7b607719597df8b3c1d63eeb5b04b92fcb9ecaf5f41564abcdc7da14498b";

    fn from_hex(text: &str) -> Vec<u8> {
        (0..text.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&text[i..i + 2], 16).expect("hex"))
            .collect()
    }

    #[test]
    fn parses_the_captured_keepalives() {
        for hex in [KEEPALIVE_A, KEEPALIVE_B] {
            let bytes = from_hex(hex);
            let (envelope, used) = Envelope::parse(&bytes).expect("parses");
            assert_eq!(used, bytes.len());
            assert_eq!(envelope.kind, KIND_KEEPALIVE);
            assert_eq!(envelope.version, VERSION);
            assert_eq!(envelope.encoded_len(), bytes.len());
        }
    }

    #[test]
    fn parses_the_captured_encrypted_message() {
        let bytes = from_hex(ENCRYPTED);
        let (envelope, used) = Envelope::parse(&bytes).expect("parses");
        assert_eq!(used, bytes.len());
        assert_eq!(envelope.kind, KIND_ENCRYPTED);
        assert_eq!(envelope.body.len(), bytes.len() - HEADER_LEN);
    }

    #[test]
    fn captured_envelopes_round_trip() {
        for hex in [KEEPALIVE_A, KEEPALIVE_B, ENCRYPTED] {
            let bytes = from_hex(hex);
            let (envelope, _) = Envelope::parse(&bytes).expect("parses");
            assert_eq!(envelope.to_vec(), bytes, "re-encoding should be exact");
        }
    }

    #[test]
    fn variant_four_carries_only_its_own_counter() {
        let bytes = from_hex(KEEPALIVE_A);
        let (envelope, _) = Envelope::parse(&bytes).expect("parses");
        let keepalive = parse_keepalive(&envelope.body).expect("keepalive");
        assert_eq!(keepalive.variant, 4);
        assert_eq!(keepalive.counter, 340_990_670);
        assert_eq!(keepalive.echoed, None);
    }

    #[test]
    fn variant_five_echoes_the_peer_counter() {
        let bytes = from_hex(KEEPALIVE_B);
        let (envelope, _) = Envelope::parse(&bytes).expect("parses");
        let keepalive = parse_keepalive(&envelope.body).expect("keepalive");
        assert_eq!(keepalive.variant, 5);
        assert_eq!(keepalive.counter, 273_459_956);
        // The echoed value is the counter variant 4 sent a moment earlier.
        assert_eq!(keepalive.echoed, Some(340_990_670));
    }

    #[test]
    fn rejects_short_and_mislabelled_envelopes() {
        assert_eq!(Envelope::parse(&[9, 4]), Err(EnvelopeError::Short(2)));
        assert_eq!(
            Envelope::parse(&[9, 4, 0, 2]),
            Err(EnvelopeError::BadLength(2))
        );
        assert_eq!(
            Envelope::parse(&[9, 4, 0, 99, 0]),
            Err(EnvelopeError::Truncated {
                claimed: 99,
                available: 5
            })
        );
    }

    #[test]
    fn an_encrypted_body_is_not_mistaken_for_a_keepalive() {
        let bytes = from_hex(ENCRYPTED);
        let (envelope, _) = Envelope::parse(&bytes).expect("parses");
        assert!(parse_keepalive(&envelope.body).is_err());
    }
}
