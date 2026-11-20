//! The receiving side of the data channel.
//!
//! A captured phone-to-Mac transfer shows the shape of the ingress:
//!
//! ```text
//! Mac listens on a TCP port; the phone opens eight connections to it.
//!   seven of them send exactly six zero bytes and nothing else
//!   the main one sends   00 00 00 00 00 00 | 00 20 | <32-byte header> | 4.8 MB
//! ```
//!
//! So every connection starts with a six-byte preamble that is all zeros in the
//! capture, and the connection that carries data continues with a big-endian
//! 16-bit header length, that many header bytes, and then a stream whose length
//! is not in the stream itself — the receiver learns it from the control channel,
//! which is why the body is exposed as a reader rather than a framed message.
//!
//! What the preamble and the header *mean* is still unknown: both are either
//! constant or high entropy across the capture, and nothing in the vendor log
//! names them. They are therefore surfaced as bytes with their sizes recorded,
//! which is what a later decoding step will need.

use std::io::{self, Read};

/// Length of the preamble every connection opens with.
pub const PREAMBLE_LEN: usize = 6;

/// Length of the header-length field that follows it.
pub const HEADER_LEN_FIELD: usize = 2;

/// Largest header this will read, as a guard against a nonsense length.
///
/// The captured header is 32 bytes, so this is far above anything a real peer
/// sends while still refusing an obviously bogus length.
pub const MAX_HEADER: usize = 4 * 1024;

/// Something that went wrong reading the ingress.
#[derive(Debug, thiserror::Error)]
pub enum IngressError {
    /// The connection ended before the preamble was complete.
    #[error("connection ended during the preamble after {0} bytes")]
    ShortPreamble(usize),
    /// The connection ended before the header was complete.
    #[error("connection ended during the header")]
    ShortHeader(#[from] io::Error),
    /// The declared header length is beyond what this will accept.
    #[error("header length {0} is over the limit")]
    HeaderTooLarge(usize),
}

/// One accepted connection, positioned at the start of its body.
#[derive(Debug)]
pub struct IncomingConnection<R> {
    preamble: [u8; PREAMBLE_LEN],
    header: Vec<u8>,
    reader: R,
}

impl<R: Read> IncomingConnection<R> {
    /// Reads the preamble and, when one follows, the header.
    ///
    /// A connection that ends right after the preamble — the seven short ones in
    /// the capture — is a valid outcome: `header` is then empty and the reader is
    /// at end of stream.
    pub fn accept(mut reader: R) -> Result<Self, IngressError> {
        let mut preamble = [0_u8; PREAMBLE_LEN];
        let mut filled = 0;
        while filled < PREAMBLE_LEN {
            match reader.read(&mut preamble[filled..]) {
                Ok(0) => return Err(IngressError::ShortPreamble(filled)),
                Ok(read) => filled += read,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) => return Err(IngressError::ShortHeader(error)),
            }
        }

        // The header length is optional: a preamble-only connection has none.
        let mut length_field = [0_u8; HEADER_LEN_FIELD];
        let mut filled = 0;
        while filled < HEADER_LEN_FIELD {
            match reader.read(&mut length_field[filled..]) {
                Ok(0) if filled == 0 => {
                    return Ok(Self {
                        preamble,
                        header: Vec::new(),
                        reader,
                    });
                }
                Ok(0) => {
                    return Err(IngressError::ShortHeader(
                        io::ErrorKind::UnexpectedEof.into(),
                    ));
                }
                Ok(read) => filled += read,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) => return Err(IngressError::ShortHeader(error)),
            }
        }
        let header_len = usize::from(u16::from_be_bytes(length_field));
        if header_len > MAX_HEADER {
            return Err(IngressError::HeaderTooLarge(header_len));
        }
        let mut header = vec![0_u8; header_len];
        reader.read_exact(&mut header)?;

        Ok(Self {
            preamble,
            header,
            reader,
        })
    }

    /// The six preamble bytes.
    #[must_use]
    pub fn preamble(&self) -> &[u8; PREAMBLE_LEN] {
        &self.preamble
    }

    /// The header bytes, empty for a preamble-only connection.
    #[must_use]
    pub fn header(&self) -> &[u8] {
        &self.header
    }

    /// Whether this connection carries data rather than only a preamble.
    #[must_use]
    pub fn carries_data(&self) -> bool {
        !self.header.is_empty()
    }

    /// The body stream.
    pub fn into_body(self) -> R {
        self.reader
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The exact first 40 bytes captured on the main data connection:
    /// six preamble bytes, a `0x0020` header length and the 32 header bytes.
    const MAIN_HEAD: &str = "000000000000\
        0020\
        0060e7daf0f3b1d835c8e1d810cff404\
        5f2aa9fcf2f34449a2c3edb0bd604296";

    /// What each of the seven short connections sent.
    const SHORT_CONNECTION: &str = "000000000000";

    fn from_hex(text: &str) -> Vec<u8> {
        let cleaned: String = text.chars().filter(char::is_ascii_hexdigit).collect();
        (0..cleaned.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&cleaned[i..i + 2], 16).expect("hex"))
            .collect()
    }

    #[test]
    fn reads_the_preamble_and_header_of_the_captured_main_connection() {
        let bytes = from_hex(MAIN_HEAD);
        let connection = IncomingConnection::accept(&bytes[..]).expect("accepts");
        assert_eq!(connection.preamble(), &[0; PREAMBLE_LEN]);
        assert!(connection.carries_data());
        // The capture shows a 0x0020 length followed by 32 header bytes.
        assert_eq!(connection.header().len(), 32);
        assert_eq!(connection.header()[0], 0x00);
        assert_eq!(connection.header()[1], 0x60);
    }

    #[test]
    fn a_preamble_only_connection_is_valid() {
        let bytes = from_hex(SHORT_CONNECTION);
        let connection = IncomingConnection::accept(&bytes[..]).expect("accepts");
        assert_eq!(connection.preamble(), &[0; PREAMBLE_LEN]);
        assert!(!connection.carries_data());
        assert_eq!(connection.header().len(), 0);
    }

    #[test]
    fn the_body_follows_the_header() {
        let mut bytes = from_hex(MAIN_HEAD);
        bytes.extend_from_slice(b"body");
        let connection = IncomingConnection::accept(&bytes[..]).expect("accepts");
        let mut body = Vec::new();
        connection
            .into_body()
            .read_to_end(&mut body)
            .expect("reads");
        assert_eq!(body, b"body", "the header must not eat the body");
    }

    #[test]
    fn a_truncated_preamble_is_an_error() {
        assert!(matches!(
            IncomingConnection::accept(&[0, 0, 0][..]),
            Err(IngressError::ShortPreamble(3))
        ));
    }

    #[test]
    fn a_truncated_header_is_an_error() {
        let mut bytes = from_hex(SHORT_CONNECTION);
        bytes.extend_from_slice(&[0x00, 0x20, 0x01]);
        assert!(matches!(
            IncomingConnection::accept(&bytes[..]),
            Err(IngressError::ShortHeader(_))
        ));
    }

    #[test]
    fn an_absurd_header_length_is_refused() {
        let mut bytes = from_hex(SHORT_CONNECTION);
        bytes.extend_from_slice(&[0xFF, 0xFF]);
        assert!(matches!(
            IncomingConnection::accept(&bytes[..]),
            Err(IngressError::HeaderTooLarge(65_535))
        ));
    }
}
