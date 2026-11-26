//! Plaintext Express TLV frames from the macOS `miexpress` serializer.
//!
//! Each node carries a big-endian type (u16), tag (u16), and value length
//! (u32), followed by exactly that many bytes. An Express frame is a one-of
//! node (type 0x0101, tag 0xffff). Its value begins with a u16 selector and
//! contains the selected node when there is a value for that selector.

/// A serialized node without interpretation of its value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Node<'a> {
    /// Numeric TLV type.
    pub kind: u16,
    /// Tag within the enclosing node.
    pub tag: u16,
    /// Bytes covered by the node's length field.
    pub value: &'a [u8],
}

const HEADER_LEN: usize = 8;
const GROUP: u16 = 0x0100;
const ONE_OF: u16 = 0x0101;
const ROOT: u16 = 0xffff;

/// Failure parsing a plaintext Express frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum FrameError {
    /// A header, selector or value ended before its declared length.
    #[error("truncated Express TLV data")]
    Truncated,
    /// The input starts with a node other than the Express root.
    #[error("invalid Express TLV root: type {kind:#06x}, tag {tag:#06x}")]
    Root {
        /// Observed type.
        kind: u16,
        /// Observed tag.
        tag: u16,
    },
    /// Bytes remain after the declared node.
    #[error("unexpected data after the Express TLV node")]
    Trailing,
    /// The selected node tag differs from the selector in the root value.
    #[error("Express frame selector {selector} does not match node tag {tag}")]
    Selector {
        /// Selector in the root.
        selector: u16,
        /// Tag of the selected node.
        tag: u16,
    },
}

impl<'a> Node<'a> {
    fn split(bytes: &'a [u8]) -> Result<(Self, &'a [u8]), FrameError> {
        let (header, bytes) = bytes
            .split_at_checked(HEADER_LEN)
            .ok_or(FrameError::Truncated)?;
        let kind = u16::from_be_bytes([header[0], header[1]]);
        let tag = u16::from_be_bytes([header[2], header[3]]);
        let length =
            u32::from_be_bytes(header[4..8].try_into().expect("four length bytes")) as usize;
        let (value, remainder) = bytes
            .split_at_checked(length)
            .ok_or(FrameError::Truncated)?;
        Ok((Self { kind, tag, value }, remainder))
    }

    /// Iterates over a group's immediate child nodes. Other node types have
    /// no children. The iterator stops after the first parsing error.
    pub fn fields(self) -> impl Iterator<Item = Result<Self, FrameError>> {
        let mut remaining = if self.kind == GROUP { self.value } else { &[] };
        std::iter::from_fn(move || {
            if remaining.is_empty() {
                return None;
            }
            Some(match Self::split(remaining) {
                Ok((node, next)) => {
                    remaining = next;
                    Ok(node)
                }
                Err(error) => {
                    remaining = &[];
                    Err(error)
                }
            })
        })
    }
}

/// A plaintext Express frame received after removing any outer protection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Frame<'a> {
    /// The selected operation. The vendor constructor uses 1 for the
    /// handshake and 3 for the stream-send descriptor.
    pub selector: u16,
    /// Group or other value associated with the selector, when present.
    pub body: Option<Node<'a>>,
}

impl<'a> Frame<'a> {
    /// Decodes one complete frame. Fields with unknown types stay opaque.
    pub fn decode(bytes: &'a [u8]) -> Result<Self, FrameError> {
        let (root, remainder) = Node::split(bytes)?;
        if (root.kind, root.tag) != (ONE_OF, ROOT) {
            return Err(FrameError::Root {
                kind: root.kind,
                tag: root.tag,
            });
        }
        if !remainder.is_empty() {
            return Err(FrameError::Trailing);
        }
        let Some((&[high, low], rest)) = root.value.split_first_chunk::<2>() else {
            return Err(FrameError::Truncated);
        };
        let selector = u16::from_be_bytes([high, low]);
        let body = if rest.is_empty() {
            None
        } else {
            let (node, remainder) = Node::split(rest)?;
            if node.tag != selector {
                return Err(FrameError::Selector {
                    selector,
                    tag: node.tag,
                });
            }
            if !remainder.is_empty() {
                return Err(FrameError::Trailing);
            }
            Some(node)
        };
        Ok(Self { selector, body })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Default selector 3 emitted by TlvItem::Serialize in the arm64 Mac
    // framework. The sample contains only constructor defaults.
    const STREAM_SEND: &[u8] = &[
        1, 1, 255, 255, 0, 0, 0, 74, 0, 3, 1, 0, 0, 3, 0, 0, 0, 64, 0, 3, 0, 0, 0, 0, 0, 4, 0, 0,
        0, 0, 0, 3, 0, 1, 0, 0, 0, 4, 255, 255, 255, 255, 0, 4, 0, 2, 0, 0, 0, 8, 255, 255, 255,
        255, 255, 255, 255, 255, 0, 5, 0, 3, 0, 0, 0, 0, 0, 5, 0, 4, 0, 0, 0, 0, 0, 5, 0, 5, 0, 0,
        0, 0,
    ];

    #[test]
    fn decodes_the_vendor_stream_send_descriptor() {
        let frame = Frame::decode(STREAM_SEND).unwrap();
        assert_eq!(frame.selector, 3);
        let fields = frame
            .body
            .unwrap()
            .fields()
            .map(|node| {
                let node = node.unwrap();
                (node.tag, node.kind, node.value.len())
            })
            .collect::<Vec<_>>();
        assert_eq!(
            fields,
            [
                (0, 3, 4),
                (1, 3, 4),
                (2, 4, 8),
                (3, 5, 0),
                (4, 5, 0),
                (5, 5, 0)
            ]
        );
    }

    #[test]
    fn checks_lengths_and_selector_before_using_the_frame() {
        assert_eq!(
            Frame::decode(&STREAM_SEND[..81]),
            Err(FrameError::Truncated)
        );
        let mut bytes = STREAM_SEND.to_vec();
        bytes[9] = 4;
        assert_eq!(
            Frame::decode(&bytes),
            Err(FrameError::Selector {
                selector: 4,
                tag: 3
            })
        );
        bytes[9] = 3;
        bytes[25] = 255;
        let mut fields = Frame::decode(&bytes).unwrap().body.unwrap().fields();
        assert_eq!(fields.next(), Some(Err(FrameError::Truncated)));
        assert_eq!(fields.next(), None);
    }
}
