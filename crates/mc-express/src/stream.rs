//! Assemble a file from authenticated Express records captured in any order.

use std::collections::BTreeMap;
use std::io::{Read, Seek, SeekFrom, Write};

use mc_proto::express_frame::{Frame, FrameError, Node};

use crate::crypto::{CryptoError, PayloadDecoder};
use crate::ingress::{IngressError, RecordReader};

pub(crate) const STREAMLET: u16 = 256;

/// Failure recovering a complete Express byte stream.
#[derive(Debug, thiserror::Error)]
pub enum AssemblyError {
    /// The TCP capture is incomplete.
    #[error(transparent)]
    Record(#[from] IngressError),
    /// Record authentication failed.
    #[error(transparent)]
    Crypto(#[from] CryptoError),
    /// Invalid plaintext frame.
    #[error(transparent)]
    Frame(#[from] FrameError),
    /// No valid streamlet group, or a field is duplicated, missing or malformed.
    #[error("invalid Express streamlet")]
    Streamlet,
    /// The sender terminated this stream with a negative status.
    #[error("Express sender ended the stream with status {0}")]
    Sender(i32),
    /// A chunk exceeds the available range, overlaps another, or conflicts with the end marker.
    #[error("conflicting Express stream data at byte {0}")]
    Range(u64),
    /// The recorded ranges do not cover the complete stream.
    #[error("incomplete Express stream: contiguous bytes {contiguous}, final offset {end:?}")]
    Incomplete {
        /// Number of contiguous bytes from the start.
        contiguous: u64,
        /// Final offset from the explicitly recorded end marker.
        end: Option<u64>,
    },
    /// The output could not be written.
    #[error("writing the recovered stream: {0}")]
    Output(#[from] std::io::Error),
}

pub(crate) struct Streamlet<'a> {
    pub(crate) id: i32,
    pub(crate) offset: u64,
    pub(crate) status: i32,
    pub(crate) bytes: &'a [u8],
}

impl<'a> Streamlet<'a> {
    pub(crate) fn parse(body: Option<Node<'a>>) -> Result<Self, AssemblyError> {
        let mut known = [None; 4];
        for field in body.ok_or(AssemblyError::Streamlet)?.fields() {
            let field = field?;
            if let Some(slot) = known.get_mut(usize::from(field.tag)) {
                if slot.replace(field).is_some() {
                    return Err(AssemblyError::Streamlet);
                }
            }
        }

        let [bytes, id, offset, status] = known;
        let bytes = bytes
            .filter(|field| field.kind == 5)
            .ok_or(AssemblyError::Streamlet)?
            .value;
        let id = i32::from_be_bytes(number(id, 3)?);
        let offset = u64::try_from(i64::from_be_bytes(number(offset, 4)?))
            .map_err(|_| AssemblyError::Streamlet)?;
        let status = i32::from_be_bytes(number(status, 3)?);
        if usize::try_from(status.max(0)).ok() != Some(bytes.len()) {
            return Err(AssemblyError::Streamlet);
        }
        Ok(Self {
            id,
            offset,
            status,
            bytes,
        })
    }
}

fn number<const SIZE: usize>(
    field: Option<Node<'_>>,
    kind: u16,
) -> Result<[u8; SIZE], AssemblyError> {
    field
        .filter(|node| node.kind == kind)
        .and_then(|node| node.value.try_into().ok())
        .ok_or(AssemblyError::Streamlet)
}

/// Recover one stream ID from its captured data connections. The output must
/// be empty and remains incomplete until this function returns success.
pub fn assemble(
    captures: impl IntoIterator<Item = impl Read>,
    decoder: &PayloadDecoder,
    stream_id: i32,
    output: &mut (impl Seek + Write),
) -> Result<u64, AssemblyError> {
    let mut ranges = Ranges::default();
    for capture in captures {
        let mut records = RecordReader::new(capture);
        while let Some(record) = records.next_record()? {
            let plaintext = decoder.decode(&record.payload)?;
            let frame = Frame::decode(&plaintext)?;
            if frame.selector != STREAMLET {
                continue;
            }
            let streamlet = Streamlet::parse(frame.body)?;
            if streamlet.id == stream_id {
                ranges.accept(&streamlet, output)?;
            }
        }
    }
    if ranges.end == Some(ranges.contiguous) && ranges.pending.is_empty() {
        output.flush()?;
        Ok(ranges.contiguous)
    } else {
        Err(AssemblyError::Incomplete {
            contiguous: ranges.contiguous,
            end: ranges.end,
        })
    }
}

#[derive(Default)]
pub(crate) struct Ranges {
    contiguous: u64,
    pending: BTreeMap<u64, u64>,
    end: Option<u64>,
}

impl Ranges {
    pub(crate) fn is_complete(&self) -> bool {
        self.end == Some(self.contiguous) && self.pending.is_empty()
    }

    pub(crate) const fn contiguous(&self) -> u64 {
        self.contiguous
    }

    pub(crate) fn accept(
        &mut self,
        streamlet: &Streamlet<'_>,
        output: &mut (impl Seek + Write),
    ) -> Result<(), AssemblyError> {
        let start = streamlet.offset;
        if streamlet.status < 0 {
            return Err(AssemblyError::Sender(streamlet.status));
        }
        if streamlet.status == 0 {
            let latest = self
                .pending
                .last_key_value()
                .map_or(self.contiguous, |(_, end)| *end);
            if latest > start || self.end.is_some_and(|end| end != start) {
                return Err(AssemblyError::Range(start));
            }
            self.end = Some(start);
            return Ok(());
        }

        let end = start
            .checked_add(streamlet.bytes.len() as u64)
            .filter(|end| i64::try_from(*end).is_ok())
            .ok_or(AssemblyError::Range(start))?;
        if self.contiguous > start
            || self.end.is_some_and(|final_offset| end > final_offset)
            || self
                .pending
                .range(..end)
                .next_back()
                .is_some_and(|(_, previous_end)| *previous_end > start)
        {
            return Err(AssemblyError::Range(start));
        }
        output.seek(SeekFrom::Start(start))?;
        output.write_all(streamlet.bytes)?;
        if start == self.contiguous {
            self.contiguous = end;
            while let Some(next) = self.pending.remove(&self.contiguous) {
                self.contiguous = next;
            }
        } else {
            self.pending.insert(start, end);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;

    #[test]
    fn fills_a_gap_after_the_end_mark_arrives_on_another_connection() {
        let mut ranges = Ranges::default();
        let mut output = Cursor::new(Vec::new());
        for (offset, status, bytes) in [(2, 3, &b"llo"[..]), (5, 0, &b""[..]), (0, 2, &b"he"[..])] {
            ranges
                .accept(
                    &Streamlet {
                        id: 42,
                        offset,
                        status,
                        bytes,
                    },
                    &mut output,
                )
                .unwrap();
        }
        assert_eq!(ranges.end, Some(5));
        assert_eq!(ranges.contiguous, 5);
        assert!(ranges.pending.is_empty());
        assert_eq!(output.into_inner(), b"hello");
    }

    #[test]
    fn rejects_overlap_between_out_of_order_pieces() {
        let mut ranges = Ranges::default();
        let mut output = Cursor::new(Vec::new());
        ranges
            .accept(
                &Streamlet {
                    id: 42,
                    offset: 2,
                    status: 3,
                    bytes: b"llo",
                },
                &mut output,
            )
            .unwrap();
        let overlap = Streamlet {
            id: 42,
            offset: 0,
            status: 3,
            bytes: b"hel",
        };
        assert!(matches!(
            ranges.accept(&overlap, &mut output),
            Err(AssemblyError::Range(0))
        ));
        assert_eq!(output.into_inner(), b"\0\0llo");
    }
}
