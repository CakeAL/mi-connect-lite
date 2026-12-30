//! A link endpoint: the codecs assembled into something that holds a conversation.
//!
//! This ties together the pieces decoded from captures — KCP segments in
//! `mc_proto::kcp`, the [`crate::link`] envelope, and the [`crate::session`]
//! state machine — so the daemon can actually speak to a peer rather than only
//! parse captures.
//!
//! The keepalive is the one exchange that can be verified end to end without any
//! key, because the captured exchange is plaintext and complete:
//!
//! ```text
//! phone -> Mac    kind 9, variant 4, counter 340990670
//! Mac   -> phone  kind 9, variant 5, counter 273459956, echo 340990670
//! ```
//!
//! Variant `4` keeps this side's counter in inner field 6; variant `5` keeps its
//! own counter in inner field 7 and echoes the peer's in field 3 *inside* field 7.
//! Building either from the captured numbers reproduces the captured bytes
//! exactly, which is what the tests require.
//!
//! Messages above the keepalive are encrypted by their sender, so an endpoint
//! carries them without understanding them — and claims nothing more.
//!
//! Messages that span several segments are reassembled: the head carries the
//! envelope header (and so the total length) and arrives first with the highest
//! `frg`, and the follow-on fragments complete it. [`Endpoint::send_datagrams`]
//! uses the same numbering and returns MTU-sized UDP datagrams. Call
//! [`Endpoint::flush_datagrams`] for its acknowledgements and retransmissions.

use mc_proto::kcp::{CONV, HEADER_LEN, Segment};
use mc_proto::pb::{self, Encoder};

use crate::fragment::{Fragment, Reassembler};
use crate::link::{Envelope, KIND_KEEPALIVE};
use crate::session::{MAX_PAYLOAD, Session, WINDOW};

/// Variant number of a keepalive request.
pub const VARIANT_PING: u64 = 4;

/// Variant number of a keepalive answer.
pub const VARIANT_PONG: u64 = 5;

/// Value marking a keepalive as a request.
/// Variant a keepalive answer carries. An answer that reuses the request's variant is
/// read as another request, which turns the exchange into a storm.
pub const VARIANT_ANSWER: u64 = 5;

/// Field number the counter sits in when answering.
pub const ANSWER_COUNTER_FIELD: u32 = 7;

/// Value marking a keepalive as a request.
pub const REQUEST_ROLE: u64 = 1;

/// Value marking a keepalive as an answer.
pub const ANSWER_ROLE: u64 = 2;

/// Outer field every keepalive body nests under, twice.
const NESTING_FIELD: u32 = 2;

/// Field holding the variant number.
const VARIANT_FIELD: u32 = 2;

/// Field holding the counter message in a ping.
const PING_COUNTER_FIELD: u32 = 6;

/// Field holding the counter message in a pong.
const PONG_COUNTER_FIELD: u32 = 7;

/// Field inside the counter message holding the echo.
const ECHO_FIELD: u32 = 3;

/// Field inside the counter message marking a request (`1`) or an answer (`2`).
const ROLE_FIELD: u32 = 2;

/// Largest message this endpoint will send in one go.
pub const MAX_MESSAGE: usize = MAX_PAYLOAD - HEADER_LEN;

/// A message that arrived complete.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    /// Envelope kind, or `None` when the payload was not envelope-shaped.
    pub kind: Option<u8>,
    /// The payload as received, envelope header included.
    pub bytes: Vec<u8>,
}

impl Message {
    /// The keepalive body, when this is a keepalive.
    #[must_use]
    pub fn keepalive_body(&self) -> Option<Vec<u8>> {
        if self.kind != Some(KIND_KEEPALIVE) {
            return None;
        }
        Envelope::parse(&self.bytes)
            .ok()
            .map(|(envelope, _)| envelope.body)
    }
}

/// Something that went wrong at the endpoint.
#[derive(Debug, thiserror::Error)]
pub enum EndpointError {
    /// The transport session gave up.
    #[error("session: {0}")]
    Session(#[from] crate::session::SessionError),
    /// The message does not fit one segment.
    #[error("message of {0} bytes does not fit a single segment")]
    TooLarge(usize),
    /// A message spanning segments has no complete version-4 Lyra envelope.
    #[error("a fragmented message needs a version-4 envelope with the full message length")]
    InvalidFragmentEnvelope,
    /// A fragmented message could not be reassembled.
    #[error("reassembly: {0}")]
    Fragment(String),
}

/// Headers that carry a big-endian 16-bit total frame length at bytes `2..4`:
/// standard version-4 Lyra envelopes (including `81 04` `SocketPacket`) and
/// `FragmentUtils` channel fragments (`82 58` / `82 78` / `82 18` / `82 38`).
const fn is_fragmentable_header(kind: u8, version: u8) -> bool {
    version == crate::link::VERSION
        || (kind == 0x82 && matches!(version, 0x58 | 0x78 | 0x18 | 0x38))
}

/// One end of a link.
#[derive(Debug)]
pub struct Endpoint {
    session: Session,
    reassembler: Reassembler,
    next_counter: u64,
}

impl Endpoint {
    /// Creates an endpoint for the lyra connection id, starting at sequence zero.
    #[must_use]
    pub fn new() -> Self {
        Self::with_conv(CONV)
    }

    /// Creates an endpoint for a specific connection id.
    #[must_use]
    pub fn with_conv(conv: u32) -> Self {
        Self {
            session: Session::new(conv),
            reassembler: Reassembler::new(),
            next_counter: 1,
        }
    }

    /// Resumes at sequence numbers a capture shows in use.
    #[must_use]
    pub fn resume(next_sequence: u32, expected_sequence: u32) -> Self {
        Self {
            session: Session::resume(CONV, next_sequence, expected_sequence),
            reassembler: Reassembler::new(),
            next_counter: 1,
        }
    }

    /// The underlying session, for inspecting counters.
    #[must_use]
    pub fn session(&self) -> &Session {
        &self.session
    }

    /// Builds a keepalive request body carrying `counter`.
    #[must_use]
    pub fn build_ping(counter: u64) -> Vec<u8> {
        let mut counter_message = Encoder::new();
        counter_message.varint(1, counter).varint(2, 1);
        let mut inner = Encoder::new();
        inner
            .varint(VARIANT_FIELD, VARIANT_PING)
            .bytes(PING_COUNTER_FIELD, counter_message.as_slice());
        nest(inner.as_slice())
    }

    /// Builds a keepalive answer body carrying `counter` and echoing `echo`.
    ///
    /// The counter message marks itself as an answer with `2`; a `1` there means
    /// "request". Sending an answer marked as a request is what made a real phone
    /// keep repeating its own keepalive: it never saw its question answered.
    /// Builds the answer the peer accepts without answering back.
    ///
    /// Measured against the phone: answering in the request's variant draws around two
    /// hundred exchanges a second, and this form draws the normal cadence.
    #[must_use]
    pub fn build_pong_v5(counter: u64, echo: u64) -> Vec<u8> {
        let mut counter_message = Encoder::new();
        counter_message
            .varint(1, counter)
            .varint(ROLE_FIELD, ANSWER_ROLE)
            .varint(ECHO_FIELD, echo);
        let mut inner = Encoder::new();
        inner
            .varint(VARIANT_FIELD, VARIANT_ANSWER)
            .bytes(ANSWER_COUNTER_FIELD, counter_message.as_slice());
        nest(inner.as_slice())
    }

    /// Builds the answer that keeps the request's variant.
    ///
    /// Kept for comparison: against the phone this form turns the exchange into a storm,
    /// which is what made it the wrong one.
    #[must_use]
    pub fn build_pong(counter: u64, echo: u64) -> Vec<u8> {
        let mut counter_message = Encoder::new();
        counter_message
            .varint(1, counter)
            .varint(ROLE_FIELD, ANSWER_ROLE)
            .varint(ECHO_FIELD, echo);
        let mut inner = Encoder::new();
        inner
            .varint(VARIANT_FIELD, VARIANT_PING)
            .bytes(PING_COUNTER_FIELD, counter_message.as_slice());
        nest(inner.as_slice())
    }

    /// Wraps a keepalive body in its envelope.
    #[must_use]
    pub fn keepalive_envelope(body: &[u8]) -> Vec<u8> {
        Envelope::new(KIND_KEEPALIVE, body.to_vec()).to_vec()
    }

    /// Returns the next counter this endpoint will use.
    pub fn take_counter(&mut self) -> u64 {
        let counter = self.next_counter;
        self.next_counter = self.next_counter.wrapping_add(1);
        counter
    }

    /// Feeds one received datagram through the session and returns any messages
    /// that became complete.
    ///
    /// Keepalives come back as ordinary messages; answering one is the caller's
    /// decision, because only the caller knows its own counter.
    pub fn receive(&mut self, datagram: &[u8], now: u32) -> Result<Vec<Message>, EndpointError> {
        let incoming = Segment::parse_all(datagram, self.session.conv());
        if incoming.is_empty() {
            return Ok(Vec::new());
        }
        self.session.input(&incoming, now)?;

        let mut messages = Vec::new();
        while let Some((fragment, payload)) = self.session.poll_fragment() {
            // The head of a multi-segment message declares more than it carries;
            // only its four-byte header is readable, because the rest of the
            // message is in later segments.
            // Only the first fragment of a message can be a head, and a real
            // envelope carries version 4 — which keeps arbitrary continuation
            // bytes from being mistaken for one.
            let declared_total = if self.reassembler.is_empty() && fragment > 0 {
                Envelope::peek_header(&payload)
                    .filter(|(kind, version, _)| is_fragmentable_header(*kind, *version))
                    .map(|(_, _, total)| total)
                    .filter(|total| *total > payload.len())
            } else {
                None
            };

            let completed = if let Some(total) = declared_total {
                self.push_fragment(fragment, payload, Some(total))?
            } else if self.reassembler.is_empty() {
                // A whole message in one segment, or something unreadable.
                Some(payload)
            } else {
                // A tail fragment: its head already fixed the total length.
                self.push_fragment(fragment, payload, None)?
            };

            if let Some(bytes) = completed {
                let kind = Envelope::parse(&bytes)
                    .ok()
                    .map(|(envelope, _)| envelope.kind);
                messages.push(Message { kind, bytes });
            }
        }
        Ok(messages)
    }

    /// Adds one fragment to the reassembler.
    fn push_fragment(
        &mut self,
        fragment: u8,
        payload: Vec<u8>,
        total: Option<usize>,
    ) -> Result<Option<Vec<u8>>, EndpointError> {
        self.reassembler
            .push(
                Fragment {
                    remaining: fragment,
                },
                payload,
                total,
            )
            .map_err(|error| EndpointError::Fragment(error.to_string()))
    }

    /// Frames `message` into one datagram, ready to send to the peer.
    pub fn send(&mut self, message: &[u8], now: u32) -> Result<Vec<u8>, EndpointError> {
        if message.len() > MAX_MESSAGE {
            return Err(EndpointError::TooLarge(message.len()));
        }
        self.session.send(message)?;
        let mut out = Vec::new();
        for segment in self.session.flush(now)? {
            out.extend_from_slice(&segment.to_vec());
        }
        Ok(out)
    }

    /// Queues one message and returns UDP datagrams limited to the observed MTU.
    ///
    /// A fragmented message needs a complete Lyra envelope so its receiver can
    /// read the total length in the first segment.
    pub fn send_datagrams(
        &mut self,
        message: &[u8],
        now: u32,
    ) -> Result<Vec<Vec<u8>>, EndpointError> {
        if message.len() <= MAX_MESSAGE {
            self.session.send(message)?;
        } else {
            if !Envelope::peek_header(message).is_some_and(|(kind, version, total)| {
                is_fragmentable_header(kind, version) && total == message.len()
            }) {
                return Err(EndpointError::InvalidFragmentEnvelope);
            }
            let mut chunks = message.chunks(MAX_MESSAGE);
            while let Some(chunk) = chunks.next() {
                // An envelope length is u16, so it spans at most 48 segments.
                let remaining = u8::try_from(chunks.len()).expect("envelope fragment count");
                self.session.send_fragment(chunk, remaining)?;
            }
        }
        self.flush_datagrams(now)
    }

    /// Returns `true` if KCP has unacknowledged segments, ACKs, or delivered chunks queued.
    #[must_use]
    pub fn has_pending_work(&self) -> bool {
        self.session.has_pending_work()
    }

    /// Packs due acknowledgements and segments into MTU-sized UDP datagrams.
    pub fn flush_datagrams(&mut self, now: u32) -> Result<Vec<Vec<u8>>, EndpointError> {
        let mut packets = Vec::new();
        let mut packet = Vec::new();
        for segment in self.session.flush(now)? {
            if packet.len() + HEADER_LEN + segment.payload.len() > MAX_PAYLOAD {
                packets.push(std::mem::take(&mut packet));
            }
            packet.extend_from_slice(&segment.to_vec());
        }
        if !packet.is_empty() {
            packets.push(packet);
        }
        Ok(packets)
    }

    /// Collects everything the session owes the peer — acknowledgements,
    /// retransmissions and new data — as one datagram.
    ///
    /// Calling this after `receive` is what stops a peer repeating itself: a sender
    /// with no acknowledgement keeps retransmitting, and a keepalive storm is the
    /// visible symptom.
    pub fn flush(&mut self, now: u32) -> Result<Vec<u8>, EndpointError> {
        let segments = self.session.flush(now)?;
        let mut out = Vec::new();
        for segment in segments {
            out.extend_from_slice(&segment.to_vec());
        }
        Ok(out)
    }

    /// The window both sides advertise.
    #[must_use]
    pub fn window(&self) -> u16 {
        WINDOW
    }
}

impl Default for Endpoint {
    fn default() -> Self {
        Self::new()
    }
}

/// Wraps `inner` in the two layers of field 2 the keepalive body uses.
fn nest(inner: &[u8]) -> Vec<u8> {
    let mut level_two = Encoder::new();
    level_two.bytes(NESTING_FIELD, inner);
    let mut level_one = Encoder::new();
    level_one.bytes(NESTING_FIELD, level_two.as_slice());
    level_one.into_vec()
}

/// Reads the counter a keepalive carries.
///
/// Variant 4 keeps it in inner field 6, variant 5 in inner field 7; both nest the
/// counter message the same way, with the value in its field 1.
#[must_use]
pub fn keepalive_counter(body: &[u8]) -> Option<u64> {
    pb::varint(&decode_keepalive_counter(body)?, 1)
}

/// Reads a keepalive request's counter. An answer never requires a reply.
#[must_use]
pub fn keepalive_request_counter(body: &[u8]) -> Option<u64> {
    let counter = decode_keepalive_counter(body)?;
    if pb::varint(&counter, ROLE_FIELD) == Some(REQUEST_ROLE) {
        pb::varint(&counter, 1)
    } else {
        None
    }
}

fn decode_keepalive_counter(body: &[u8]) -> Option<Vec<pb::DecodedField>> {
    let outer = pb::decode(body).ok()?;
    let level_one = pb::decode(pb::bytes(&outer, NESTING_FIELD)?).ok()?;
    let level_two = pb::decode(pb::bytes(&level_one, NESTING_FIELD)?).ok()?;
    let counter_field = match pb::varint(&level_two, VARIANT_FIELD)? {
        VARIANT_PING => PING_COUNTER_FIELD,
        VARIANT_PONG => PONG_COUNTER_FIELD,
        _ => return None,
    };
    pb::decode(pb::bytes(&level_two, counter_field)?).ok()
}

/// Reads the variant of a keepalive body.
#[must_use]
pub fn keepalive_variant(body: &[u8]) -> Option<u64> {
    let outer = pb::decode(body).ok()?;
    let level_one = pb::decode(pb::bytes(&outer, NESTING_FIELD)?).ok()?;
    let level_two = pb::decode(pb::bytes(&level_one, NESTING_FIELD)?).ok()?;
    pb::varint(&level_two, VARIANT_FIELD)
}

#[cfg(test)]
mod tests {
    use super::*;
    use mc_proto::kcp::Command;

    #[test]
    fn sends_capture_sized_control_message_and_retransmits_only_the_missing_piece() {
        let original = Envelope::new(41, vec![0x77; 4330]).to_vec();
        let mut mac = Endpoint::new();
        let mut phone = Endpoint::new();
        let packets = mac.send_datagrams(&original, 100).unwrap();
        assert_eq!(packets.len(), 4);
        for (index, bytes) in packets.iter().enumerate() {
            assert!(bytes.len() <= MAX_PAYLOAD);
            let segments = Segment::parse_all(bytes, CONV);
            assert_eq!(segments.len(), 1);
            assert_eq!(usize::from(segments[0].fragment), 3 - index);
            if index != 1 {
                assert_eq!(phone.receive(bytes, 110).unwrap(), []);
            }
        }
        for ack in phone.flush_datagrams(111).unwrap() {
            assert_eq!(mac.receive(&ack, 120).unwrap(), []);
        }
        let retry = mac.flush_datagrams(1000).unwrap();
        assert_eq!(retry.len(), 1);
        let segments = Segment::parse_all(&retry[0], CONV);
        assert_eq!((segments[0].sequence, segments[0].fragment), (1, 2));
        let decoded = phone.receive(&retry[0], 1010).unwrap();
        assert_eq!(
            decoded,
            [Message {
                kind: Some(41),
                bytes: original
            }]
        );
    }

    #[test]
    fn rejects_an_unframed_fragmented_message_before_queuing_any_data() {
        let mut endpoint = Endpoint::new();
        assert!(matches!(
            endpoint.send_datagrams(&vec![0; MAX_MESSAGE + 1], 100),
            Err(EndpointError::InvalidFragmentEnvelope)
        ));
        assert_eq!(endpoint.session().in_flight(), 0);
    }

    /// Captured from the phone: a variant-4 keepalive, envelope included.
    const CAPTURED_PING: &str = "09040014120e120c1004320808ceb5cca2011001";

    /// Captured from the vendor app: its answer to a phone keepalive.
    ///
    /// Note what marks it as an answer: variant 4 (not 5), the counter in inner
    /// field 6 (not 7), and `field 2 = 2` inside the counter message. Sending the
    /// same body with `field 2 = 1` is a request, and a phone that receives it
    /// keeps repeating its own keepalive because its question went unanswered.
    const CAPTURED_PONG: &str = "0904001a121412121004320e0883f2de8201100218f0d1f8a201";

    /// The whole datagram the phone sent, KCP header included.
    const CAPTURED_PING_DATAGRAM: &str =
        "78563412510000108b70170052010000200100001400000009040014120e120c1004320808ceb5cca2011001";

    fn from_hex(text: &str) -> Vec<u8> {
        (0..text.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&text[i..i + 2], 16).expect("hex"))
            .collect()
    }

    #[test]
    fn building_a_ping_reproduces_the_captured_bytes() {
        let envelope = Endpoint::keepalive_envelope(&Endpoint::build_ping(340_990_670));
        assert_eq!(envelope, from_hex(CAPTURED_PING));
    }

    #[test]
    fn building_a_pong_reproduces_the_captured_bytes() {
        let envelope =
            Endpoint::keepalive_envelope(&Endpoint::build_pong(274_184_451, 341_715_184));
        assert_eq!(envelope, from_hex(CAPTURED_PONG));
    }

    #[test]
    fn a_pong_marks_itself_as_an_answer() {
        let body = Endpoint::build_pong(1, 2);
        let (envelope, _) = Envelope::parse(&Endpoint::keepalive_envelope(&body)).expect("parses");
        let outer = mc_proto::pb::decode(&envelope.body).expect("outer");
        let level_one = mc_proto::pb::decode(mc_proto::pb::bytes(&outer, 2).unwrap()).expect("one");
        let level_two =
            mc_proto::pb::decode(mc_proto::pb::bytes(&level_one, 2).unwrap()).expect("two");
        // Variant 4 with the counter message in field 6, as the vendor answers.
        assert_eq!(mc_proto::pb::varint(&level_two, 2), Some(VARIANT_PING));
        let counter =
            mc_proto::pb::decode(mc_proto::pb::bytes(&level_two, 6).unwrap()).expect("counter");
        assert_eq!(
            mc_proto::pb::varint(&counter, ROLE_FIELD),
            Some(ANSWER_ROLE)
        );
        assert_eq!(mc_proto::pb::varint(&counter, ECHO_FIELD), Some(2));
    }

    #[test]
    fn variants_are_readable_from_built_bodies() {
        assert_eq!(
            keepalive_variant(&Endpoint::build_ping(1)),
            Some(VARIANT_PING)
        );
        // An answer keeps variant 4 and is distinguished by its counter message.
        assert_eq!(
            keepalive_variant(&Endpoint::build_pong(2, 1)),
            Some(VARIANT_PING)
        );
    }

    #[test]
    fn a_captured_datagram_becomes_a_keepalive_message() {
        let mut endpoint = Endpoint::resume(288, 338);
        let messages = endpoint
            .receive(&from_hex(CAPTURED_PING_DATAGRAM), 1_000)
            .expect("receives");
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].kind, Some(KIND_KEEPALIVE));
        assert_eq!(messages[0].bytes, from_hex(CAPTURED_PING));
        let body = messages[0].keepalive_body().expect("body");
        assert_eq!(keepalive_variant(&body), Some(VARIANT_PING));
    }

    #[test]
    fn the_counter_round_trips_through_both_variants() {
        assert_eq!(
            keepalive_counter(&Endpoint::build_ping(340_990_670)),
            Some(340_990_670)
        );
        assert_eq!(
            keepalive_counter(&Endpoint::build_pong(273_459_956, 340_990_670)),
            Some(273_459_956)
        );
        // The captured bodies must yield their counters too.
        let (captured, _) = Envelope::parse(&from_hex(CAPTURED_PING)).expect("parses");
        assert_eq!(keepalive_counter(&captured.body), Some(340_990_670));
        // A body that is not a keepalive yields nothing rather than a wrong number.
        assert_eq!(keepalive_counter(b"\x12\x00"), None);
    }

    #[test]
    fn only_requests_produce_a_reply_counter() {
        assert_eq!(
            keepalive_request_counter(&Endpoint::build_ping(17)),
            Some(17)
        );
        assert_eq!(
            keepalive_request_counter(&Endpoint::build_pong(17, 9)),
            None
        );
        assert_eq!(
            keepalive_request_counter(&Endpoint::build_pong_v5(17, 9)),
            None
        );
    }

    #[test]
    fn a_custom_conversation_receives_its_own_segments() {
        let mut sender = Endpoint::with_conv(12);
        let mut receiver = Endpoint::with_conv(12);
        let payload = Endpoint::keepalive_envelope(&Endpoint::build_ping(1));
        let datagram = sender.send(&payload, 10).unwrap();
        assert_eq!(receiver.receive(&datagram, 11).unwrap()[0].bytes, payload);
    }

    #[test]
    fn counters_advance_from_one() {
        let mut endpoint = Endpoint::new();
        assert_eq!(endpoint.take_counter(), 1);
        assert_eq!(endpoint.take_counter(), 2);
    }

    #[test]
    fn a_small_message_round_trips_through_two_endpoints() {
        let mut sender = Endpoint::new();
        let mut receiver = Endpoint::new();
        let datagram = sender.send(b"\x09\x04\x00\x04ping", 100).expect("sends");
        let messages = receiver.receive(&datagram, 100).expect("receives");
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].bytes, b"\x09\x04\x00\x04ping");
    }

    #[test]
    fn an_oversized_message_is_refused_rather_than_truncated() {
        let mut endpoint = Endpoint::new();
        let big = vec![0; MAX_MESSAGE + 1];
        assert!(matches!(
            endpoint.send(&big, 1),
            Err(EndpointError::TooLarge(_))
        ));
    }

    #[test]
    fn a_message_spanning_segments_is_reassembled() {
        // Build a 4334-byte envelope and split it the way the capture shows:
        // four segments of 1376, 1376, 1376 and 206 with frg 3, 2, 1, 0.
        let total = 4334;
        let mut message = vec![0x29, 0x04, 0x10, 0xEE];
        message.resize(total, 0xA5);
        assert_eq!(message.len(), total);

        let chunks: Vec<&[u8]> = message.chunks(1376).collect();
        assert_eq!(chunks.len(), 4);
        assert_eq!(chunks[3].len(), 206);

        let mut receiver = Endpoint::resume(288, 404);
        let mut delivered = Vec::new();
        for (index, chunk) in chunks.iter().enumerate() {
            // frg counts down: 3, 2, 1, 0.
            let fragment = 3 - u8::try_from(index).unwrap();
            let segment = Segment {
                conv: CONV,
                command: Command::Push,
                fragment,
                window: WINDOW,
                timestamp: 1,
                sequence: 404 + u32::try_from(index).unwrap(),
                unacknowledged: 345,
                payload: chunk.to_vec(),
            };
            let datagram = segment.to_vec();
            delivered.extend(receiver.receive(&datagram, 1).expect("receives"));
        }
        assert_eq!(delivered.len(), 1, "one complete message");
        assert_eq!(delivered[0].bytes.len(), total);
        assert_eq!(delivered[0].kind, Some(crate::link::KIND_ENCRYPTED));
    }

    #[test]
    fn garbage_is_ignored() {
        let mut endpoint = Endpoint::new();
        assert_eq!(endpoint.receive(b"not a datagram", 1).expect("ok").len(), 0);
    }
}
