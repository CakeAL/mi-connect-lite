//! The KCP segment format lyra's link layer uses over UDP.
//!
//! Captured on this network between the phone (`10.0.0.6`) and the vendor app
//! (`10.0.0.4`), a datagram carries one or more segments laid out exactly as
//! KCP defines them, little-endian throughout:
//!
//! ```text
//! conv   u32   0x12345678 on every segment captured
//! cmd    u8    81 push, 82 ack, 83 wask, 84 wins
//! frg    u8    fragment number, 0 for an unfragmented message
//! wnd    u16   receive window, 0x1000 in both directions
//! ts     u32   send timestamp
//! sn     u32   sequence number
//! una   u32    first unacknowledged sequence number
//! len   u32    payload length
//! ```
//!
//! A single datagram may hold several segments back to back, which the vendor
//! app does when it answers a push with an acknowledgement and a push of its own.
//!
//! Only the encoding lives here. The acknowledgement, retransmission and window
//! behaviour is a state machine and belongs in `mc-transport`.

/// Fixed segment header length.
pub const HEADER_LEN: usize = 24;

/// Connection id observed on lyra's link layer.
pub const CONV: u32 = 0x1234_5678;

/// Something that went wrong reading a segment.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum SegmentError {
    /// Fewer than [`HEADER_LEN`] bytes were available.
    #[error("segment needs {HEADER_LEN} bytes, only {0} present")]
    Short(usize),
    /// The declared payload ran past the end of the buffer.
    #[error("segment claims {claimed} payload bytes but only {available} remain")]
    Truncated {
        /// Bytes the header declared.
        claimed: usize,
        /// Bytes actually present.
        available: usize,
    },
}

/// What a segment asks of its peer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    /// Deliver this payload.
    Push,
    /// Acknowledge receipt of a sequence number.
    Ack,
    /// Ask the peer how big its window is.
    WindowAsk,
    /// Tell the peer how big this side's window is.
    WindowSize,
    /// A command this build does not classify.
    Other(u8),
}

impl Command {
    /// Classifies a command byte.
    #[must_use]
    pub const fn from_raw(raw: u8) -> Self {
        match raw {
            81 => Self::Push,
            82 => Self::Ack,
            83 => Self::WindowAsk,
            84 => Self::WindowSize,
            other => Self::Other(other),
        }
    }

    /// The command byte.
    #[must_use]
    pub const fn to_raw(self) -> u8 {
        match self {
            Self::Push => 81,
            Self::Ack => 82,
            Self::WindowAsk => 83,
            Self::WindowSize => 84,
            Self::Other(other) => other,
        }
    }
}

/// One KCP segment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Segment {
    /// Connection id.
    pub conv: u32,
    /// What the segment asks for.
    pub command: Command,
    /// Fragment index within a message; `0` for an unfragmented one.
    pub fragment: u8,
    /// Advertised receive window.
    pub window: u16,
    /// Send timestamp.
    pub timestamp: u32,
    /// Sequence number.
    pub sequence: u32,
    /// First unacknowledged sequence number.
    pub unacknowledged: u32,
    /// Payload bytes.
    pub payload: Vec<u8>,
}

impl Segment {
    /// Encodes the segment, header then payload.
    #[must_use]
    pub fn to_vec(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(HEADER_LEN + self.payload.len());
        out.extend_from_slice(&self.conv.to_le_bytes());
        out.push(self.command.to_raw());
        out.push(self.fragment);
        out.extend_from_slice(&self.window.to_le_bytes());
        out.extend_from_slice(&self.timestamp.to_le_bytes());
        out.extend_from_slice(&self.sequence.to_le_bytes());
        out.extend_from_slice(&self.unacknowledged.to_le_bytes());
        out.extend_from_slice(
            &u32::try_from(self.payload.len())
                .unwrap_or(u32::MAX)
                .to_le_bytes(),
        );
        out.extend_from_slice(&self.payload);
        out
    }

    /// Reads one segment from the front of `input`.
    ///
    /// Returns the segment and how many bytes it consumed.
    pub fn parse(input: &[u8]) -> Result<(Self, usize), SegmentError> {
        if input.len() < HEADER_LEN {
            return Err(SegmentError::Short(input.len()));
        }
        let conv = u32::from_le_bytes([input[0], input[1], input[2], input[3]]);
        let command = Command::from_raw(input[4]);
        let fragment = input[5];
        let window = u16::from_le_bytes([input[6], input[7]]);
        let timestamp = u32::from_le_bytes([input[8], input[9], input[10], input[11]]);
        let sequence = u32::from_le_bytes([input[12], input[13], input[14], input[15]]);
        let unacknowledged = u32::from_le_bytes([input[16], input[17], input[18], input[19]]);
        let length = u32::from_le_bytes([input[20], input[21], input[22], input[23]]) as usize;
        let available = input.len() - HEADER_LEN;
        if length > available {
            return Err(SegmentError::Truncated {
                claimed: length,
                available,
            });
        }
        Ok((
            Self {
                conv,
                command,
                fragment,
                window,
                timestamp,
                sequence,
                unacknowledged,
                payload: input[HEADER_LEN..HEADER_LEN + length].to_vec(),
            },
            HEADER_LEN + length,
        ))
    }

    /// Parses every segment in a datagram.
    ///
    /// Parsing stops at the first segment that does not use the lyra connection
    /// id, because a datagram may legitimately end without padding.
    #[must_use]
    pub fn parse_all(input: &[u8], conv: u32) -> Vec<Self> {
        let mut segments = Vec::new();
        let mut offset = 0;
        while offset + HEADER_LEN <= input.len() {
            let Ok((segment, used)) = Self::parse(&input[offset..]) else {
                break;
            };
            if segment.conv != conv {
                break;
            }
            offset += used;
            segments.push(segment);
        }
        segments
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Captured verbatim from the phone: a push carrying a 20-byte payload.
    const PHONE_PUSH: &str =
        "78563412510000108b70170052010000200100001400000009040014120e120c1004320808ceb5cca2011001";

    /// Captured verbatim from the vendor app: an acknowledgement.
    const APP_ACK: &str = "7856341252000010a46b1700200100002101000000000000";

    /// Captured verbatim from the vendor app: an ack and a push in one datagram.
    const APP_DOUBLE: &str = "78563412520000108b7017005201000053010000000000007856341251000010a46b170020010000530100001a0000000904001a1214121210053a0e08f4d5b28201100118ceb5cca201";

    fn from_hex(text: &str) -> Vec<u8> {
        (0..text.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&text[i..i + 2], 16).expect("hex"))
            .collect()
    }

    #[test]
    fn parses_the_captured_push() {
        let bytes = from_hex(PHONE_PUSH);
        let (segment, used) = Segment::parse(&bytes).expect("parses");
        assert_eq!(used, bytes.len());
        assert_eq!(segment.conv, CONV);
        assert_eq!(segment.command, Command::Push);
        assert_eq!(segment.fragment, 0);
        assert_eq!(segment.window, 0x1000);
        assert_eq!(segment.timestamp, 0x0017_708b);
        assert_eq!(segment.sequence, 338);
        assert_eq!(segment.unacknowledged, 288);
        assert_eq!(segment.payload.len(), 20);
        assert_eq!(
            segment.payload,
            from_hex("09040014120e120c1004320808ceb5cca2011001")
        );
    }

    #[test]
    fn parses_the_captured_ack() {
        let bytes = from_hex(APP_ACK);
        let (segment, used) = Segment::parse(&bytes).expect("parses");
        assert_eq!(used, bytes.len());
        assert_eq!(segment.command, Command::Ack);
        assert_eq!(segment.sequence, 288);
        assert_eq!(segment.unacknowledged, 289);
        assert_eq!(segment.payload.len(), 0);
    }

    #[test]
    fn parses_two_segments_from_one_datagram() {
        let bytes = from_hex(APP_DOUBLE);
        let segments = Segment::parse_all(&bytes, CONV);
        assert_eq!(segments.len(), 2, "the vendor app packs two segments");
        assert_eq!(segments[0].command, Command::Ack);
        assert_eq!(segments[1].command, Command::Push);
        assert_eq!(segments[1].payload.len(), 26);
    }

    #[test]
    fn captured_segments_round_trip() {
        for hex in [PHONE_PUSH, APP_ACK, APP_DOUBLE] {
            let bytes = from_hex(hex);
            let segments = Segment::parse_all(&bytes, CONV);
            let rebuilt: Vec<u8> = segments.iter().flat_map(Segment::to_vec).collect();
            assert_eq!(rebuilt, bytes, "re-encoding should reproduce the capture");
        }
    }

    #[test]
    fn rejects_short_and_truncated_input() {
        assert_eq!(Segment::parse(&[0; 10]), Err(SegmentError::Short(10)));
        let mut bytes = from_hex(APP_ACK);
        // Claim a payload that is not there.
        bytes[20..24].copy_from_slice(&99_u32.to_le_bytes());
        assert_eq!(
            Segment::parse(&bytes),
            Err(SegmentError::Truncated {
                claimed: 99,
                available: 0
            })
        );
    }

    #[test]
    fn parse_all_stops_at_a_foreign_connection() {
        let mut bytes = from_hex(APP_ACK);
        bytes.extend_from_slice(&from_hex(APP_ACK));
        // Corrupt the second segment's conv so it is not ours.
        let second = bytes.len() - from_hex(APP_ACK).len();
        bytes[second] ^= 0xFF;
        assert_eq!(Segment::parse_all(&bytes, CONV).len(), 1);
    }

    #[test]
    fn commands_round_trip() {
        for raw in [81_u8, 82, 83, 84, 0, 200] {
            assert_eq!(Command::from_raw(raw).to_raw(), raw);
        }
    }
}
