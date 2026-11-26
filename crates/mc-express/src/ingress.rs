//! TCP record framing for the `ExpressChannel` data plane.
//!
//! The sender writes a ten-byte header for each record. Its final four bytes
//! give the big-endian payload length. The examined macOS sender emits six
//! zero bytes before this length. A captured transfer has records of 2,097,248,
//! 2,097,248, 636,836 and 96 bytes, each preceded by this header.

use std::io::{self, Read};

/// Number of bytes before the payload length.
pub const PREFIX_LEN: usize = 6;
/// Number of bytes in a complete record header.
pub const HEADER_LEN: usize = PREFIX_LEN + 4;
/// Local allocation limit per record, above the observed 2 MiB chunk size.
pub const MAX_RECORD_LEN: usize = 4 * 1024 * 1024;

/// A failure reading an Express data stream.
#[derive(Debug, thiserror::Error)]
pub enum IngressError {
    /// A record header or payload could not be read, including a premature EOF.
    #[error("reading express {part}: {source}")]
    Read {
        /// Which part of the record was being read.
        part: &'static str,
        /// Underlying I/O error.
        source: io::Error,
    },
    /// The length exceeds the local allocation limit.
    #[error("express record length {0} exceeds {MAX_RECORD_LEN} bytes")]
    RecordTooLarge(usize),
}

/// One data record, with its original header and opaque payload.
#[derive(Debug, PartialEq, Eq)]
pub struct Record {
    /// Header as it appeared on the wire.
    pub header: [u8; HEADER_LEN],
    /// Encoded record body.
    pub payload: Vec<u8>,
}

/// Reads complete records from a connection or a reassembled TCP stream.
#[derive(Debug)]
pub struct RecordReader<R> {
    reader: R,
    at_start: bool,
}

impl<R: Read> RecordReader<R> {
    /// Wraps a stream at its first record.
    pub const fn new(reader: R) -> Self {
        Self {
            reader,
            at_start: true,
        }
    }

    /// Reads the next record. A clean EOF, or a connection containing only six
    /// zero bytes, returns `None`. EOF inside a record is an error.
    pub fn next_record(&mut self) -> Result<Option<Record>, IngressError> {
        let mut header = [0; HEADER_LEN];
        let mut filled = 0;
        while filled < HEADER_LEN {
            match self.reader.read(&mut header[filled..]) {
                Ok(0) if filled == 0 => return Ok(None),
                Ok(0) if self.at_start && filled == PREFIX_LEN && header == [0; HEADER_LEN] => {
                    return Ok(None);
                }
                Ok(0) => {
                    return Err(IngressError::Read {
                        part: "header",
                        source: io::ErrorKind::UnexpectedEof.into(),
                    });
                }
                Ok(read) => filled += read,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(source) => {
                    return Err(IngressError::Read {
                        part: "header",
                        source,
                    });
                }
            }
        }

        self.at_start = false;
        let length =
            u32::from_be_bytes(header[6..].try_into().expect("four length bytes")) as usize;
        if length > MAX_RECORD_LEN {
            return Err(IngressError::RecordTooLarge(length));
        }
        let mut payload = vec![0; length];
        self.reader
            .read_exact(&mut payload)
            .map_err(|source| IngressError::Read {
                part: "payload",
                source,
            })?;
        Ok(Some(Record { header, payload }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_all_four_records_at_the_offsets_observed_in_the_capture() {
        let lengths = [0x20_0060_u32, 0x20_0060, 0x09_b7a4, 0x60];
        let mut data = Vec::new();
        for length in lengths {
            data.extend_from_slice(&[0; PREFIX_LEN]);
            data.extend_from_slice(&length.to_be_bytes());
            data.resize(data.len() + length as usize, 0xab);
        }

        let mut stream = RecordReader::new(data.as_slice());
        for length in lengths {
            let record = stream.next_record().unwrap().unwrap();
            assert_eq!(record.payload.len(), length as usize);
            assert_eq!(record.payload[0], 0xab);
        }
        assert_eq!(stream.next_record().unwrap(), None);
    }

    #[test]
    fn only_a_six_byte_zero_stub_is_accepted_as_an_empty_connection() {
        assert_eq!(RecordReader::new(&[0; 6][..]).next_record().unwrap(), None);
        for truncated in [&[1, 0, 0, 0, 0, 0][..], &[0; 7], &[0; 9]] {
            assert!(matches!(
                RecordReader::new(truncated).next_record(),
                Err(IngressError::Read { part: "header", .. })
            ));
        }
    }

    #[test]
    fn rejects_oversized_and_truncated_payloads() {
        assert!(matches!(
            RecordReader::new(&[0, 0, 0, 0, 0, 0, 0xff, 0xff, 0xff, 0xff][..]).next_record(),
            Err(IngressError::RecordTooLarge(_))
        ));
        assert!(matches!(
            RecordReader::new(&[0, 0, 0, 0, 0, 0, 0, 0, 0, 2, 1][..]).next_record(),
            Err(IngressError::Read {
                part: "payload",
                ..
            })
        ));
    }
}
