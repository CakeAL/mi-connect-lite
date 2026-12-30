//! Reassembling messages that span several KCP segments.
//!
//! A captured exchange between the phone and the vendor app turns out to contain
//! real multi-segment messages, which pins the model down — including one detail
//! that is easy to get backwards.
//!
//! ```text
//! frg=3  sn=404  len=1376   29 04 10 ee ...   ← head: envelope header lives here
//! frg=2  sn=405  len=1376
//! frg=1  sn=406  len=1376
//! frg=0  sn=407  len=206
//! ```
//!
//! KCP numbers fragments **downwards**: `frg` counts how many fragments follow, so
//! the final fragment is `0` and the head carries the largest number. Concatenating
//! in ascending order puts the tail first and reads a nonsense header; only
//! ascending-by-`frg` *descending* order rebuilds the message. On the captured
//! bytes that is the difference between reading kind `41` with a declared length of
//! 4334 and reading kind `46` with a declared length of 61354.
//!
//! The envelope header sits at the front of the whole message, so only the head
//! fragment can say what the message is or how long it will be. A reassembler
//! therefore cannot know how much is expected until the head arrives.

use std::collections::BTreeMap;

use mc_proto::kcp::Segment;

/// Something that went wrong reassembling.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ReassemblyError {
    /// The declared total length is smaller than the bytes already collected.
    #[error("declared length {declared} is below the {collected} bytes collected")]
    Inconsistent {
        /// Length the head fragment declared.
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

/// A fragment's position, taken straight from the segment's `frg` field.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Fragment {
    /// How many fragments follow this one; `0` means this is the last.
    pub remaining: u8,
}

impl Fragment {
    /// Reads the numbering from a segment.
    #[must_use]
    pub const fn of(segment: &Segment) -> Self {
        Self {
            remaining: segment.fragment,
        }
    }

    /// Whether this fragment ends the message.
    #[must_use]
    pub const fn is_last(&self) -> bool {
        self.remaining == 0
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
    /// `total` is the length the envelope header declared; supply it only for the
    /// head fragment. Returns the whole message once every fragment is present.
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
        self.parts.insert(fragment.remaining, payload);

        let Some(total) = self.total else {
            return Ok(None);
        };
        let collected: usize = self.parts.values().map(Vec::len).sum();
        if collected < total {
            return Ok(None);
        }

        // Highest `frg` first: that is the head of the message.
        let mut message = Vec::with_capacity(total);
        for (_remaining, part) in std::mem::take(&mut self.parts).into_iter().rev() {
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
    use mc_proto::kcp::Command;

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
    fn the_head_is_the_fragment_with_the_highest_number() {
        assert!(!Fragment::of(&segment(3, Vec::new())).is_last());
        assert!(Fragment::of(&segment(0, Vec::new())).is_last());
    }

    /// The captured message, in the order the capture shows it on the wire.
    fn captured_parts() -> Vec<(u8, Vec<u8>)> {
        let mut head = vec![0x29, 0x04, 0x10, 0xee];
        head.resize(1376, 0xAA);
        let mut second = vec![0xBB; 1376];
        second[0] = 0x11;
        vec![
            (3, head),
            (2, second),
            (1, vec![0xCC; 1376]),
            (0, {
                let mut tail = vec![0xDD; 206];
                tail[0] = 0x99;
                tail
            }),
        ]
    }

    #[test]
    fn reassembles_the_captured_message_in_the_right_order() {
        let mut reassembler = Reassembler::new();
        let total = 1376 * 3 + 206;
        let mut message = None;
        for (remaining, payload) in captured_parts() {
            let declared = if remaining == 3 { Some(total) } else { None };
            message = reassembler
                .push(
                    Fragment::of(&segment(remaining, payload.clone())),
                    payload,
                    declared,
                )
                .expect("pushes");
        }
        let message = message.expect("complete");
        assert_eq!(message.len(), total);

        // The envelope header only makes sense with the head first.
        assert_eq!(message[0], 0x29);
        assert_eq!(u16::from_be_bytes([message[2], message[3]]), 4334);
        // And the tail really is at the end.
        assert_eq!(message[total - 206], 0x99);
        assert_eq!(message[total - 1], 0xDD);
    }

    #[test]
    fn ascending_order_would_produce_a_nonsense_header() {
        // Guards the mistake this module exists to avoid.
        let parts = captured_parts();
        let ascending: Vec<u8> = parts
            .iter()
            .rev()
            .flat_map(|(_, payload)| payload.clone())
            .collect();
        assert_eq!(ascending[0], 0x99, "ascending starts with the tail");
        assert_ne!(ascending[0], 0x29);
    }

    #[test]
    fn a_missing_fragment_holds_the_message_back() {
        let mut reassembler = Reassembler::new();
        let head = vec![1; 50];
        let partial = reassembler
            .push(Fragment::of(&segment(1, head.clone())), head, Some(100))
            .expect("pushes");
        assert!(partial.is_none());
        assert_eq!(reassembler.held(), 1);
        let tail = vec![2; 50];
        let message = reassembler
            .push(Fragment::of(&segment(0, tail.clone())), tail, None)
            .expect("pushes");
        assert_eq!(message.map(|m| m.len()), Some(100));
        assert!(
            reassembler.is_empty(),
            "state resets after a complete message"
        );
    }

    #[test]
    fn a_declared_length_below_what_is_collected_is_rejected() {
        let mut reassembler = Reassembler::new();
        let payload = vec![0; 100];
        reassembler
            .push(Fragment::of(&segment(1, payload.clone())), payload, None)
            .expect("pushes");
        let extra = vec![0; 10];
        assert_eq!(
            reassembler.push(Fragment::of(&segment(0, extra.clone())), extra, Some(50)),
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
