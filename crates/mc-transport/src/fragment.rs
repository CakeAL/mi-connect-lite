//! Reassembling messages that span several KCP segments.
//!
//! A captured exchange between the phone and the vendor app shows a 4334-byte
//! message arriving as four segments:
//!
//! ```text
//! frg=3  sn=404  len=1376   first bytes of the whole message
//! frg=2  sn=405  len=1376
//! frg=1  sn=406  len=1376
//! frg=0  sn=407  len=206    remainder
//! ```
//!
//! Two details matter and are easy to get wrong:
//!
//! * the envelope header sits at the front of the **whole** message, so only the
//!   segment that happens to carry the first bytes can be parsed on its own;
//! * the segments do **not** arrive in `frg` order. The capture shows `3, 2, 1, 0`
//!   on the wire, so a reassembler has to key on `frg` and the total length rather
//!   than on arrival order.
//!
//! Total length comes from the envelope header of the first fragment, which means
//! reassembly cannot know how much is expected until that fragment arrives.

use std::collections::BTreeMap;

use mc_proto::kcp::Segment;

/// Something that went wrong reassembling.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ReassemblyError {
    /// The declared total length is smaller than the bytes already collected.
    #[error("declared length {declared} is below the {collected} bytes collected")]
    Inconsistent {
        /// Length the first fragment declared.
        declared: usize,
        /// Bytes collected so far.
        collected: usize,
    },
    /// The reassembled message is larger than the limit.
    #[error("message would be {0} bytes, over the limit")]
    TooLarge(usize),
}

/// Largest message that will be reassembled.
pub const MAX_MESSAGE: usize = 1 << 20;

/// Which fragment a segment carries and how many there are.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Fragment {
    /// Zero-based index of this fragment.
    pub index: u8,
    /// Whether this fragment carries the head of the message.
    pub is_first: bool,
}

impl Fragment {
    /// Reads the fragment numbering from a segment.
    ///
    /// KCP counts fragments down from `count - 1` to `0`, so `frg == 0` marks the
    /// last fragment sent, which is also the one carrying the head of the message
    /// in this stack.
    #[must_use]
    pub const fn of(segment: &Segment) -> Self {
        Self {
            index: segment.fragment,
            is_first: segment.fragment == 0,
        }
    }
}

/// Collects fragments of one message.
#[derive(Debug, Default)]
pub struct Reassembler {
    parts: BTreeMap<u8, Vec<u8>>,
    total: Option<usize>,
}

impl Reassembler {
    /// An empty reassembler.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether any fragment is held.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.parts.is_empty()
    }

    /// Number of fragments held.
    #[must_use]
    pub fn held(&self) -> usize {
        self.parts.len()
    }

    /// Adds a fragment.
    ///
    /// `total` is the length the envelope header declared; pass it only for the
    /// head fragment. Returns the complete message once every fragment is present.
    pub fn push(
        &mut self,
        fragment: Fragment,
        payload: Vec<u8>,
        total: Option<usize>,
    ) -> Result<Option<Vec<u8>>, ReassemblyError> {
        if let Some(total) = total {
            if total > MAX_MESSAGE {
                return Err(ReassemblyError::TooLarge(total));
            }
            // Count the fragment being added too, so the check is against the
            // message as it would be after this call.
            let collected: usize = self.parts.values().map(Vec::len).sum::<usize>() + payload.len();
            if total < collected {
                return Err(ReassemblyError::Inconsistent {
                    declared: total,
                    collected,
                });
            }
            self.total = Some(total);
        }
        self.parts.insert(fragment.index, payload);

        let Some(total) = self.total else {
            return Ok(None);
        };
        let collected: usize = self.parts.values().map(Vec::len).sum();
        if collected < total {
            return Ok(None);
        }

        // Every fragment is present: stitch them back together low index first.
        let mut message = Vec::with_capacity(total);
        for (_index, part) in std::mem::take(&mut self.parts) {
            message.extend_from_slice(&part);
        }
        self.total = None;
        if message.len() != total {
            return Err(ReassemblyError::Inconsistent {
                declared: total,
                collected: message.len(),
            });
        }
        Ok(Some(message))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mc_proto::kcp::{Command, HEADER_LEN};

    fn segment(fragment: u8, payload: Vec<u8>) -> Segment {
        Segment {
            conv: 0x1234_5678,
            command: Command::Push,
            fragment,
            window: 0x1000,
            timestamp: 0,
            sequence: 0,
            unacknowledged: 0,
            payload,
        }
    }

    #[test]
    fn fragment_zero_is_the_head() {
        assert!(Fragment::of(&segment(0, Vec::new())).is_first);
        assert!(!Fragment::of(&segment(3, Vec::new())).is_first);
    }

    #[test]
    fn reassembles_in_the_order_the_capture_shows() {
        // Mirrors the captured 4334-byte message: frg 3, 2, 1, 0 on the wire.
        let mut reassembler = Reassembler::new();
        let mut calls = [
            (3_u8, vec![b'c'; 1376]),
            (2, vec![b'b'; 1376]),
            (1, vec![b'a'; 1376]),
            (0, vec![b'h'; HEADER_LEN + 202]),
        ];
        let total = 1376 * 3 + HEADER_LEN + 202;
        let mut message = None;
        for (index, payload) in &mut calls {
            let declared = if *index == 0 { Some(total) } else { None };
            message = reassembler
                .push(
                    Fragment::of(&segment(*index, payload.clone())),
                    payload.clone(),
                    declared,
                )
                .expect("pushes");
        }
        let message = message.expect("complete");
        assert_eq!(message.len(), total);
        // Low fragment index comes first in the rebuilt message.
        assert_eq!(
            &message[..HEADER_LEN + 202],
            vec![b'h'; HEADER_LEN + 202].as_slice()
        );
        assert_eq!(&message[message.len() - 1..], b"c");
    }

    #[test]
    fn a_missing_fragment_holds_the_message_back() {
        let mut reassembler = Reassembler::new();
        let total = 100;
        let first = reassembler
            .push(
                Fragment::of(&segment(0, vec![1; 50])),
                vec![1; 50],
                Some(total),
            )
            .expect("pushes");
        assert!(first.is_none());
        assert_eq!(reassembler.held(), 1);
        let second = reassembler
            .push(Fragment::of(&segment(1, vec![2; 50])), vec![2; 50], None)
            .expect("pushes");
        assert_eq!(second.map(|m| m.len()), Some(total));
        assert!(
            reassembler.is_empty(),
            "state resets after a complete message"
        );
    }

    #[test]
    fn fragments_arriving_out_of_order_still_reassemble() {
        let mut reassembler = Reassembler::new();
        let head = vec![9_u8; 10];
        let tail = vec![7_u8; 10];
        assert!(
            reassembler
                .push(Fragment::of(&segment(1, tail.clone())), tail.clone(), None)
                .expect("pushes")
                .is_none()
        );
        let message = reassembler
            .push(
                Fragment::of(&segment(0, head.clone())),
                head.clone(),
                Some(20),
            )
            .expect("pushes")
            .expect("complete");
        assert_eq!(&message[..10], head.as_slice());
        assert_eq!(&message[10..], tail.as_slice());
    }

    #[test]
    fn a_declared_length_below_what_is_collected_is_rejected() {
        let mut reassembler = Reassembler::new();
        reassembler
            .push(Fragment::of(&segment(1, vec![0; 100])), vec![0; 100], None)
            .expect("pushes");
        assert_eq!(
            reassembler.push(
                Fragment::of(&segment(0, vec![0; 10])),
                vec![0; 10],
                Some(50)
            ),
            Err(ReassemblyError::Inconsistent {
                declared: 50,
                collected: 110
            })
        );
    }

    #[test]
    fn an_oversized_message_is_refused() {
        let mut reassembler = Reassembler::new();
        assert_eq!(
            reassembler.push(
                Fragment::of(&segment(0, Vec::new())),
                Vec::new(),
                Some(MAX_MESSAGE + 1)
            ),
            Err(ReassemblyError::TooLarge(MAX_MESSAGE + 1))
        );
    }
}
