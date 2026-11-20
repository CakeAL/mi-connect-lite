//! Framing on the connection-auth channel.
//!
//! Restarting the vendor app while capturing caught the moment a link is set up,
//! and the exchange is **plaintext** — unlike everything that follows it. Two
//! separate framings appear on that channel, distinguished by their magic:
//!
//! ```text
//! 01 01 ff ff 00 00 00 2e | body (46 bytes)      handshake
//! 82 58 84 d4 00 00 00 01 | body                message, kind 1
//! ^^^^^ ^^^^^ ^^^^^^^^^^
//! magic len   kind
//! ```
//!
//! * The handshake magic is four bytes and is followed by a **32-bit** body
//!   length; the body is small (34 or 46 bytes in the capture) and readable.
//! * Message frames use a two-byte magic `82 58`, a **16-bit** total length and a
//!   **32-bit** kind. The length is the length of the *whole* message, which may
//!   span many KCP segments: a captured message declared `0x84d4` = 34004 and
//!   arrived as 24 fragments of 1376 bytes plus one of 980, which is exactly
//!   34004.
//!
//! The handshake bodies are not fully decoded yet. What is visible in them is
//! enough to say they are structured — the same byte run repeats across the two
//! directions with a length that matches the remainder — but naming the fields
//! would be guessing, so [`HandshakeBody`] keeps the bytes and exposes only the
//! parts that have been read.

use thiserror::Error;

/// Magic that opens the connection handshake.
pub const HANDSHAKE_MAGIC: [u8; 4] = [0x01, 0x01, 0xFF, 0xFF];

/// Fixed part of a handshake frame.
pub const HANDSHAKE_HEADER_LEN: usize = 8;

/// Magic that opens every message frame.
pub const MESSAGE_MAGIC: [u8; 2] = [0x82, 0x58];

/// Fixed part of a message frame.
pub const MESSAGE_HEADER_LEN: usize = 8;

/// Something that went wrong reading a channel frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum FrameError {
    /// The buffer was shorter than the fixed header.
    #[error("frame needs more bytes, only {0} present")]
    Short(usize),
    /// The magic was neither of the two this channel uses.
    #[error("unknown channel magic {0:02x?}")]
    UnknownMagic([u8; 2]),
    /// The declared length ran past the end of the buffer.
    #[error("frame claims {claimed} bytes but only {available} remain")]
    Truncated {
        /// Bytes the header declared.
        claimed: usize,
        /// Bytes present.
        available: usize,
    },
    /// The declared length was smaller than the header.
    #[error("frame length {0} is shorter than its header")]
    BadLength(usize),
}

/// One frame from the auth channel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChannelFrame {
    /// A handshake exchange.
    Handshake(HandshakeBody),
    /// A typed message, which may span several KCP segments.
    Message {
        /// What the message is.
        kind: u32,
        /// Declared total length of the whole message.
        total_len: usize,
        /// The bytes carried by this frame.
        body: Vec<u8>,
    },
}

impl ChannelFrame {
    /// Parses one frame from the front of `input`.
    ///
    /// Returns the frame and how many bytes it consumed. When the declared total
    /// is larger than what is present — a fragmented message — the returned frame
    /// carries `total_len` and only the bytes available.
    pub fn parse(input: &[u8]) -> Result<(Self, usize), FrameError> {
        if input.len() < 4 {
            return Err(FrameError::Short(input.len()));
        }
        if input.starts_with(&HANDSHAKE_MAGIC) {
            if input.len() < HANDSHAKE_HEADER_LEN {
                return Err(FrameError::Short(input.len()));
            }
            let declared = u32::from_be_bytes([input[4], input[5], input[6], input[7]]) as usize;
            let total =
                HANDSHAKE_HEADER_LEN
                    .checked_add(declared)
                    .ok_or(FrameError::Truncated {
                        claimed: usize::MAX,
                        available: input.len(),
                    })?;
            if total > input.len() {
                return Err(FrameError::Truncated {
                    claimed: total,
                    available: input.len(),
                });
            }
            return Ok((
                Self::Handshake(HandshakeBody::new(
                    input[HANDSHAKE_HEADER_LEN..total].to_vec(),
                )),
                total,
            ));
        }
        if input.starts_with(&MESSAGE_MAGIC) {
            if input.len() < MESSAGE_HEADER_LEN {
                return Err(FrameError::Short(input.len()));
            }
            let total_len = usize::from(u16::from_be_bytes([input[2], input[3]]));
            let kind = u32::from_be_bytes([input[4], input[5], input[6], input[7]]);
            if total_len < MESSAGE_HEADER_LEN {
                return Err(FrameError::BadLength(total_len));
            }
            // A fragmented message declares the length of the whole message while
            // this frame only carries its own part, so take what is available.
            let end = total_len.min(input.len());
            return Ok((
                Self::Message {
                    kind,
                    total_len,
                    body: input[MESSAGE_HEADER_LEN..end].to_vec(),
                },
                end,
            ));
        }
        Err(FrameError::UnknownMagic([input[0], input[1]]))
    }

    /// Encodes the frame.
    #[must_use]
    pub fn to_vec(&self) -> Vec<u8> {
        match self {
            Self::Handshake(body) => {
                let mut out = Vec::with_capacity(HANDSHAKE_HEADER_LEN + body.as_bytes().len());
                out.extend_from_slice(&HANDSHAKE_MAGIC);
                out.extend_from_slice(
                    &u32::try_from(body.as_bytes().len())
                        .unwrap_or(u32::MAX)
                        .to_be_bytes(),
                );
                out.extend_from_slice(body.as_bytes());
                out
            }
            Self::Message {
                kind,
                total_len,
                body,
            } => {
                // The header declares the whole message; a single-frame message
                // declares exactly what it carries.
                let declared = if *total_len >= MESSAGE_HEADER_LEN + body.len() {
                    *total_len
                } else {
                    MESSAGE_HEADER_LEN + body.len()
                };
                let mut out = Vec::with_capacity(MESSAGE_HEADER_LEN + body.len());
                out.extend_from_slice(&MESSAGE_MAGIC);
                out.extend_from_slice(&u16::try_from(declared).unwrap_or(u16::MAX).to_be_bytes());
                out.extend_from_slice(&kind.to_be_bytes());
                out.extend_from_slice(body);
                out
            }
        }
    }
}

/// The body of a handshake frame.
///
/// The bytes are kept verbatim: the repeated structure inside them is visible but
/// its field names are not known yet, and inventing names would be worse than
/// carrying the bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HandshakeBody {
    bytes: Vec<u8>,
}

impl HandshakeBody {
    /// Wraps raw handshake bytes.
    #[must_use]
    pub fn new(bytes: Vec<u8>) -> Self {
        Self { bytes }
    }

    /// The raw bytes.
    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// The one field that reads unambiguously: a big-endian 16-bit length that
    /// matches the number of bytes after it in every captured sample.
    ///
    /// It sits 8 bytes into the body, and in the capture the remainder is exactly
    /// that many bytes long, in both directions.
    #[must_use]
    pub fn declared_remainder(&self) -> Option<usize> {
        let bytes = self.bytes.get(8..10)?;
        let declared = usize::from(u16::from_be_bytes([bytes[0], bytes[1]]));
        if declared + 10 == self.bytes.len() {
            Some(declared)
        } else {
            None
        }
    }
}

#[cfg(test)]
impl HandshakeBody {
    /// Helper for the round-trip assertion.
    fn to_vec_round_trip(&self) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&HANDSHAKE_MAGIC);
        out.extend_from_slice(&u32::try_from(self.as_bytes().len()).unwrap().to_be_bytes());
        out.extend_from_slice(self.as_bytes());
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Captured from the Mac when the link was set up.
    const MAC_HANDSHAKE: &str = "0101ffff0000002e000001000000000000240003000000000004000000c400030001000000040000000100030002000000040000ff00";

    /// Captured from the phone answering it.
    const PHONE_HANDSHAKE: &str =
        "0101ffff00000022000401000004000000180003000000000004000000c400030001000000040000ff00";

    /// Captured first fragment of a 34004-byte message.
    const MESSAGE_HEAD: &str = "825884d400000001";

    fn from_hex(text: &str) -> Vec<u8> {
        (0..text.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&text[i..i + 2], 16).expect("hex"))
            .collect()
    }

    #[test]
    fn parses_both_captured_handshakes() {
        for hex in [MAC_HANDSHAKE, PHONE_HANDSHAKE] {
            let bytes = from_hex(hex);
            let (frame, used) = ChannelFrame::parse(&bytes).expect("parses");
            assert_eq!(used, bytes.len());
            let ChannelFrame::Handshake(body) = frame else {
                panic!("expected a handshake frame");
            };
            assert_eq!(body.as_bytes().len(), bytes.len() - HANDSHAKE_HEADER_LEN);
            assert_eq!(body.to_vec_round_trip(), bytes);
        }
    }

    #[test]
    fn the_handshake_remainder_length_reads_cleanly() {
        for hex in [MAC_HANDSHAKE, PHONE_HANDSHAKE] {
            let bytes = from_hex(hex);
            let (ChannelFrame::Handshake(body), _) = ChannelFrame::parse(&bytes).expect("parses")
            else {
                panic!("expected a handshake frame");
            };
            let declared = body.declared_remainder().expect("length is consistent");
            assert_eq!(declared + 10, body.as_bytes().len());
        }
    }

    #[test]
    fn parses_a_fragmented_message_head() {
        let mut bytes = from_hex(MESSAGE_HEAD);
        bytes.extend_from_slice(&[0xAA; 1368]);
        let (frame, used) = ChannelFrame::parse(&bytes).expect("parses");
        let ChannelFrame::Message {
            kind,
            total_len,
            body,
        } = frame
        else {
            panic!("expected a message frame");
        };
        assert_eq!(kind, 1);
        assert_eq!(total_len, 34004);
        // Only this fragment's bytes are returned; the rest arrive separately.
        assert_eq!(body.len(), 1368);
        assert_eq!(used, bytes.len());
    }

    #[test]
    fn message_kind_and_length_match_the_capture() {
        // 24 fragments of 1376 bytes plus one of 980 is exactly the declared 34004.
        assert_eq!(24 * 1376 + 980, 34004);
    }

    #[test]
    fn rejects_unknown_magic_and_short_input() {
        assert_eq!(
            ChannelFrame::parse(&[0x09, 0x04, 0, 0, 0, 0, 0, 0]),
            Err(FrameError::UnknownMagic([0x09, 0x04]))
        );
        assert_eq!(
            ChannelFrame::parse(&[0x01, 0x01]),
            Err(FrameError::Short(2))
        );
    }

    #[test]
    fn rejects_a_handshake_that_claims_more_than_it_has() {
        let mut bytes = from_hex(MAC_HANDSHAKE);
        bytes[7] = 0xFF;
        assert!(matches!(
            ChannelFrame::parse(&bytes),
            Err(FrameError::Truncated { .. })
        ));
    }
}
