//! The KCP session that sits on top of the segment codec.
//!
//! This is the reliable half: sequence numbers, acknowledgements, retransmission
//! on timeout, and in-order delivery to the application. It follows the behaviour
//! visible in the captures rather than inventing one:
//!
//! * each side keeps its own sequence counter — the phone was at 338 while the
//!   vendor app was at 288 in the same exchange;
//! * an acknowledgement names the sequence number it acknowledges in `sn` and the
//!   next sequence number it expects in `una`;
//! * both sides advertise window `0x1000`.
//!
//! What is **not** implemented is congestion control. The captures show
//! `nfastresend=0` and a modest window, so there is no evidence yet of what this
//! stack does under congestion, and guessing would be worse than leaving it out.
//! Retransmission is therefore driven purely by the retransmission timeout.

use std::collections::{BTreeMap, VecDeque};

use mc_proto::kcp::{Command, HEADER_LEN, Segment};

/// Sequence numbers are 32-bit and wrap.
const SEQUENCE_WRAP: u32 = 1 << 31;

/// Receive window advertised by both sides in the captures.
pub const WINDOW: u16 = 0x1000;

/// Largest payload that still fits one segment.
pub const MAX_PAYLOAD: usize = 1400;

/// Lowest retransmission timeout, in milliseconds.
pub const RTO_MIN: u32 = 30;

/// Highest retransmission timeout, in milliseconds.
pub const RTO_MAX: u32 = 60_000;

/// Per-segment exponential backoff cap for retransmissions, in milliseconds.
///
/// With `MAX_RETRANSMITS = 12` and a LAN RTT clamped to `RTO_MIN = 30 ms`,
/// capping individual retry waits at 3 s survives multi-second Wi-Fi DTIM
/// stalls (~19 s total) without leaving a genuinely dead peer undetected for
/// 2–3 minutes.
pub const RETRANSMIT_MAX_BACKOFF: u32 = 3_000;

/// Initial retransmission timeout, in milliseconds.
pub const RTO_INITIAL: u32 = 200;

/// How many times a segment may be retransmitted before giving up.
pub const MAX_RETRANSMITS: u32 = 12;

/// Something that went wrong using a session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum SessionError {
    /// The payload does not fit in one segment.
    #[error("payload is {0} bytes, larger than one segment allows")]
    PayloadTooLarge(usize),
    /// A segment belongs to a different connection.
    #[error("segment has connection id {0:#010x}, session is {1:#010x}")]
    ForeignConnection(u32, u32),
    /// Every attempt to deliver a segment timed out.
    #[error("sequence {0} was retransmitted too many times")]
    Unreachable(u32),
}

/// A segment waiting for its acknowledgement.
#[derive(Debug, Clone)]
struct Pending {
    segment: Segment,
    last_sent: u32,
    attempts: u32,
}

/// A KCP session.
#[derive(Debug)]
pub struct Session {
    conv: u32,
    mtu: usize,
    snd_nxt: u32,
    snd_una: u32,
    rcv_nxt: u32,
    pending: BTreeMap<u32, Pending>,
    out_of_order: BTreeMap<u32, (u8, Vec<u8>)>,
    delivered: VecDeque<(u8, Vec<u8>)>,
    acknowledgements: Vec<(u32, u32)>,
    srtt: f64,
    rttvar: f64,
    rto: u32,
    measurements: u32,
}

impl Session {
    /// Creates a session for a connection id.
    #[must_use]
    pub fn new(conv: u32) -> Self {
        Self {
            conv,
            mtu: MAX_PAYLOAD,
            snd_nxt: 0,
            snd_una: 0,
            rcv_nxt: 0,
            pending: BTreeMap::new(),
            out_of_order: BTreeMap::new(),
            delivered: VecDeque::new(),
            acknowledgements: Vec::new(),
            srtt: 0.0,
            rttvar: 0.0,
            rto: RTO_INITIAL,
            measurements: 0,
        }
    }

    /// Resumes a session at sequence numbers a capture shows in use.
    ///
    /// Both sides keep their own counters, and a capture taken mid-conversation
    /// starts somewhere other than zero, so replaying real traffic needs this.
    #[must_use]
    pub fn resume(conv: u32, next_sequence: u32, expected_sequence: u32) -> Self {
        let mut session = Self::new(conv);
        session.snd_nxt = next_sequence;
        session.snd_una = next_sequence;
        session.rcv_nxt = expected_sequence;
        session
    }

    /// The connection id.
    #[must_use]
    pub fn conv(&self) -> u32 {
        self.conv
    }

    /// The next sequence number this side will use.
    #[must_use]
    pub fn next_sequence(&self) -> u32 {
        self.snd_nxt
    }

    /// The next sequence number expected from the peer.
    #[must_use]
    pub fn expected_sequence(&self) -> u32 {
        self.rcv_nxt
    }

    /// The current retransmission timeout, in milliseconds.
    #[must_use]
    pub fn rto(&self) -> u32 {
        self.rto
    }

    /// Segments still waiting for acknowledgement.
    #[must_use]
    pub fn in_flight(&self) -> usize {
        self.pending.len()
    }

    /// Returns `true` if segments, acknowledgements, or delivered payloads remain queued.
    #[must_use]
    pub fn has_pending_work(&self) -> bool {
        !self.pending.is_empty() || !self.acknowledgements.is_empty() || !self.delivered.is_empty()
    }

    /// Queues a payload for delivery, returning its sequence number.
    ///
    /// The payload must fit one segment.
    pub fn send(&mut self, payload: &[u8]) -> Result<u32, SessionError> {
        self.send_fragment(payload, 0)
    }

    pub(crate) fn send_fragment(
        &mut self,
        payload: &[u8],
        fragment: u8,
    ) -> Result<u32, SessionError> {
        if payload.len() > self.mtu.saturating_sub(HEADER_LEN) {
            return Err(SessionError::PayloadTooLarge(payload.len()));
        }
        let sequence = self.snd_nxt;
        self.snd_nxt = self.snd_nxt.wrapping_add(1);
        self.pending.insert(
            sequence,
            Pending {
                segment: Segment {
                    conv: self.conv,
                    command: Command::Push,
                    fragment,
                    window: WINDOW,
                    timestamp: 0,
                    sequence,
                    unacknowledged: self.rcv_nxt,
                    payload: payload.to_vec(),
                },
                last_sent: 0,
                attempts: 0,
            },
        );
        Ok(sequence)
    }

    /// Collects the segments that should go out at time `now`.
    ///
    /// Newly queued segments, segments whose retransmission timer has expired and
    /// a pending acknowledgement are all returned together, because a datagram
    /// carries as many segments as fit.
    pub fn flush(&mut self, now: u32) -> Result<Vec<Segment>, SessionError> {
        let mut out: Vec<Segment> = std::mem::take(&mut self.acknowledgements)
            .into_iter()
            .map(|(sequence, timestamp)| self.ack_segment(sequence, timestamp))
            .collect();

        // A Wi-Fi DTIM sleep can drop a short burst of packets even though the
        // LAN round trip is only a few milliseconds. Retrying every RTO_MIN
        // burns all retransmission attempts before the phone wakes up. Back
        // off exponentially per segment (and cap each wait) so a brief radio
        // stall does not tear down a healthy long-lived Mesh connection.
        let due: Vec<u32> = self
            .pending
            .iter()
            .filter(|(_, pending)| {
                pending.attempts == 0
                    || now.wrapping_sub(pending.last_sent)
                        >= retransmission_timeout(self.rto, pending.attempts)
            })
            .map(|(sequence, _)| *sequence)
            .collect();

        for sequence in due {
            let Some(pending) = self.pending.get_mut(&sequence) else {
                continue;
            };
            if pending.attempts >= MAX_RETRANSMITS {
                return Err(SessionError::Unreachable(sequence));
            }
            pending.attempts += 1;
            pending.last_sent = now;
            let mut segment = pending.segment.clone();
            segment.timestamp = now;
            segment.unacknowledged = self.rcv_nxt;
            segment.window = WINDOW;
            out.push(segment);
        }
        Ok(out)
    }

    /// Builds the acknowledgement for what has been received so far.
    fn ack_segment(&self, sequence: u32, timestamp: u32) -> Segment {
        Segment {
            conv: self.conv,
            command: Command::Ack,
            fragment: 0,
            window: WINDOW,
            timestamp,
            sequence,
            unacknowledged: self.rcv_nxt,
            payload: Vec::new(),
        }
    }

    /// Processes segments received at time `now`.
    pub fn input(&mut self, segments: &[Segment], now: u32) -> Result<(), SessionError> {
        for segment in segments {
            if segment.conv != self.conv {
                return Err(SessionError::ForeignConnection(segment.conv, self.conv));
            }
            match segment.command {
                Command::Ack => self.on_ack(segment, now),
                Command::Push => self.on_push(segment),
                _ => {}
            }
            self.acknowledge_before(segment.unacknowledged);
        }
        Ok(())
    }

    /// Applies the receive cursor carried by every segment from the peer.
    fn acknowledge_before(&mut self, receive_cursor: u32) {
        if sequence_after(receive_cursor, self.snd_una)
            && !sequence_after(receive_cursor, self.snd_nxt)
        {
            self.pending.retain(|&sequence, pending| {
                pending.attempts == 0 || !sequence_after(receive_cursor, sequence)
            });
            self.snd_una = receive_cursor;
        }
    }

    /// Handles an acknowledgement, updating the round-trip estimate.
    fn on_ack(&mut self, segment: &Segment, now: u32) {
        if let Some(pending) = self.pending.remove(&segment.sequence) {
            // Only first transmissions give a clean round-trip sample.
            if pending.attempts <= 1 {
                self.observe_rtt(u32_to_f64(now.wrapping_sub(pending.last_sent)));
            }
        }
    }

    /// Handles a push, buffering out-of-order payloads until the gap closes.
    fn on_push(&mut self, segment: &Segment) {
        if sequence_after(segment.sequence, self.rcv_nxt)
            && segment.sequence.wrapping_sub(self.rcv_nxt) >= u32::from(WINDOW)
        {
            return;
        }
        self.acknowledgements
            .push((segment.sequence, segment.timestamp));
        if segment.sequence == self.rcv_nxt {
            self.delivered
                .push_back((segment.fragment, segment.payload.clone()));
            self.rcv_nxt = self.rcv_nxt.wrapping_add(1);
            while let Some((fragment, payload)) = self.out_of_order.remove(&self.rcv_nxt) {
                self.delivered.push_back((fragment, payload));
                self.rcv_nxt = self.rcv_nxt.wrapping_add(1);
            }
        } else if sequence_after(segment.sequence, self.rcv_nxt) {
            self.out_of_order.insert(
                segment.sequence,
                (segment.fragment, segment.payload.clone()),
            );
        }
        // Anything else is a duplicate: already delivered, so only the
        // acknowledgement above matters.
    }

    /// Updates the smoothed round-trip time and timeout.
    fn observe_rtt(&mut self, sample: f64) {
        if self.measurements == 0 {
            self.srtt = sample;
            self.rttvar = sample / 2.0;
        } else {
            self.rttvar = 0.75 * self.rttvar + 0.25 * (self.srtt - sample).abs();
            self.srtt = 0.875 * self.srtt + 0.125 * sample;
        }
        self.measurements = self.measurements.saturating_add(1);
        let computed = self.srtt + 4.0 * self.rttvar;
        // Clamp in floating point first so the integer conversion below cannot
        // truncate or lose a sign; the bounds are the documented RTO limits.
        let clamped = computed.clamp(f64::from(RTO_MIN), f64::from(RTO_MAX));
        self.rto = round_to_u32(clamped);
    }

    /// Takes the next payload that has been delivered in order, with the `frg`
    /// value its segment carried.
    ///
    /// The fragment index is needed to reassemble messages that span segments, so
    /// it is surfaced rather than discarded.
    pub fn poll_fragment(&mut self) -> Option<(u8, Vec<u8>)> {
        self.delivered.pop_front()
    }

    /// Takes the next payload, discarding the fragment index.
    pub fn poll(&mut self) -> Option<Vec<u8>> {
        self.poll_fragment().map(|(_, payload)| payload)
    }
}

/// Rounds a value already clamped into `RTO_MIN..=RTO_MAX` to `u32`.
///
/// The casts are safe because the caller clamps first; the attributes say so
/// rather than hiding the conversion behind a pointless parse.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn round_to_u32(value: f64) -> u32 {
    value.round() as u32
}

/// Time to wait before the next retransmission of a segment.
///
/// `attempts` is the number of sends already made (the first transmission is
/// `1`), so the first retry waits the base RTO, the second twice that, and so
/// on. The per-segment wait is capped at `RETRANSMIT_MAX_BACKOFF` (or `rto`
/// itself if the measured RTT already exceeds it, up to `RTO_MAX`) so brief
/// Wi-Fi stalls survive while dead peers still fail within ~20 s.
fn retransmission_timeout(rto: u32, attempts: u32) -> u32 {
    if attempts <= 1 {
        return rto;
    }
    let shift = attempts.saturating_sub(1).min(16);
    let cap = RETRANSMIT_MAX_BACKOFF.max(rto).min(RTO_MAX);
    rto.saturating_mul(1_u32 << shift).min(cap)
}

/// Converts a `u32` to `f64` without a lossy cast lint.
fn u32_to_f64(value: u32) -> f64 {
    f64::from(value)
}

/// Whether `a` is newer than `b`, allowing for sequence wrap.
fn sequence_after(a: u32, b: u32) -> bool {
    a.wrapping_sub(b) < SEQUENCE_WRAP && a != b
}

#[cfg(test)]
mod tests {
    use super::*;

    const CONV: u32 = 0x1234_5678;

    /// Delivers whatever `from` has queued into `to`, dropping nothing.
    fn pump(from: &mut Session, to: &mut Session, now: u32) {
        let segments = from.flush(now).expect("flush");
        if !segments.is_empty() {
            to.input(&segments, now).expect("input");
        }
    }

    #[test]
    fn a_payload_crosses_a_session_pair() {
        let mut client = Session::new(CONV);
        let mut server = Session::new(CONV);

        let sequence = client.send(b"hello").expect("sends");
        assert_eq!(sequence, 0);

        pump(&mut client, &mut server, 100);
        assert_eq!(server.poll(), Some(b"hello".to_vec()));
        assert_eq!(server.expected_sequence(), 1);

        // The acknowledgement releases the sender's pending segment.
        pump(&mut server, &mut client, 105);
        assert_eq!(client.in_flight(), 0);
        assert_eq!(client.rto(), RTO_MIN, "a fast ack clamps to the minimum");
    }

    #[test]
    fn sequence_numbers_increment_per_payload() {
        let mut client = Session::new(CONV);
        assert_eq!(client.send(b"a").unwrap(), 0);
        assert_eq!(client.send(b"b").unwrap(), 1);
        assert_eq!(client.next_sequence(), 2);
    }

    #[test]
    fn several_payloads_arrive_in_order() {
        let mut client = Session::new(CONV);
        let mut server = Session::new(CONV);
        for index in 0..5_u8 {
            client.send(&[index]).expect("sends");
        }
        pump(&mut client, &mut server, 100);
        for index in 0..5_u8 {
            assert_eq!(server.poll(), Some(vec![index]));
        }
        assert_eq!(server.poll(), None);
    }

    #[test]
    fn out_of_order_arrival_is_delivered_in_order() {
        let mut client = Session::new(CONV);
        let mut server = Session::new(CONV);
        client.send(b"first").unwrap();
        client.send(b"second").unwrap();

        let segments = client.flush(100).expect("flush");
        assert_eq!(segments.len(), 2);
        // Deliver the second one first.
        server.input(&segments[1..], 100).expect("input");
        assert_eq!(server.poll(), None, "nothing is delivered before the gap");
        server.input(&segments[..1], 101).expect("input");
        assert_eq!(server.poll(), Some(b"first".to_vec()));
        assert_eq!(server.poll(), Some(b"second".to_vec()));
    }

    #[test]
    fn replies_echo_each_push_and_advertise_the_receive_cursor() {
        let mut sender = Session::new(CONV);
        let mut receiver = Session::new(CONV);
        sender.send(b"first").unwrap();
        let first = sender.flush(80).unwrap().pop().unwrap();
        sender.send(b"second").unwrap();
        let second = sender.flush(100).unwrap().pop().unwrap();

        receiver.input(&[second], 101).unwrap();
        let ack = receiver.flush(101).unwrap().pop().unwrap();
        assert_eq!(
            (ack.sequence, ack.timestamp, ack.unacknowledged),
            (1, 100, 0)
        );
        receiver.input(&[first], 102).unwrap();
        receiver.send(b"response").unwrap();
        let replies = receiver.flush(102).unwrap();
        assert_eq!((replies[0].sequence, replies[0].timestamp), (0, 80));
        assert!(replies.iter().all(|segment| segment.unacknowledged == 2));

        // Drop both individual ACKs. The response's cursor confirms both sends.
        sender.input(&replies[1..], 103).unwrap();
        assert_eq!(sender.in_flight(), 0);
        assert_eq!(sender.poll(), Some(b"response".to_vec()));
    }

    #[test]
    fn a_lost_segment_is_retransmitted_after_the_timeout() {
        let mut client = Session::new(CONV);
        let mut server = Session::new(CONV);
        client.send(b"lost then found").unwrap();

        let first = client.flush(100).expect("flush");
        assert_eq!(first.len(), 1);
        // Drop it entirely.

        // Nothing is due yet.
        assert_eq!(client.flush(100 + RTO_MIN / 2).expect("flush").len(), 0);

        // Once the timeout passes it is resent.
        let resent = client.flush(100 + RTO_INITIAL).expect("flush");
        assert_eq!(resent.len(), 1);
        assert_eq!(resent[0].sequence, 0);
        assert_eq!(resent[0].payload, b"lost then found");

        server.input(&resent, 100 + RTO_INITIAL).expect("input");
        assert_eq!(server.poll(), Some(b"lost then found".to_vec()));
    }

    #[test]
    fn a_duplicate_push_is_acknowledged_but_not_delivered_twice() {
        let mut client = Session::new(CONV);
        let mut server = Session::new(CONV);
        client.send(b"once").unwrap();
        let segments = client.flush(100).expect("flush");
        server.input(&segments, 100).expect("input");
        server.input(&segments, 101).expect("input");
        assert_eq!(server.poll(), Some(b"once".to_vec()));
        assert_eq!(server.poll(), None);
        // But the duplicate still earns an acknowledgement.
        let replies = server.flush(102).expect("flush");
        assert!(replies.iter().any(|s| s.command == Command::Ack));
    }

    #[test]
    fn the_round_trip_estimate_moves_towards_measurements() {
        let mut client = Session::new(CONV);
        let mut server = Session::new(CONV);
        assert_eq!(client.rto(), RTO_INITIAL);
        client.send(b"x").unwrap();
        pump(&mut client, &mut server, 1_000);
        pump(&mut server, &mut client, 1_050);
        // A 50 ms round trip must produce a timeout above the sample.
        assert!(client.rto() >= 50);
        assert!(client.rto() < RTO_INITIAL);
    }

    #[test]
    fn an_overlong_payload_is_rejected() {
        let mut client = Session::new(CONV);
        let too_big = vec![0; MAX_PAYLOAD + 1];
        assert_eq!(
            client.send(&too_big),
            Err(SessionError::PayloadTooLarge(MAX_PAYLOAD + 1))
        );
    }

    #[test]
    fn a_segment_for_another_connection_is_rejected() {
        let mut client = Session::new(CONV);
        let segment = Segment {
            conv: 0xDEAD_BEEF,
            command: Command::Push,
            fragment: 0,
            window: WINDOW,
            timestamp: 0,
            sequence: 0,
            unacknowledged: 0,
            payload: b"nope".to_vec(),
        };
        assert_eq!(
            client.input(&[segment], 1),
            Err(SessionError::ForeignConnection(0xDEAD_BEEF, CONV))
        );
    }

    #[test]
    fn giving_up_reports_the_stuck_sequence() {
        let mut client = Session::new(CONV);
        client.send(b"never arrives").unwrap();
        let mut now = 100;
        let mut result = Ok(Vec::new());
        for _ in 0..=MAX_RETRANSMITS + 2 {
            result = client.flush(now);
            if result.is_err() {
                break;
            }
            now += RTO_MAX;
        }
        assert_eq!(result, Err(SessionError::Unreachable(0)));
    }

    #[test]
    fn retransmissions_back_off_exponentially_and_survive_a_brief_outage() {
        let mut client = Session::new(CONV);
        client.send(b"wait for the radio").unwrap();

        // Establish a fast RTT so the base timeout is the minimum (30 ms).
        client.rto = RTO_MIN;
        let first = client.flush(100).expect("initial send");
        assert_eq!(first.len(), 1);

        // The first retry uses the base RTO, then waits 2x, 4x, 8x and 16x.
        let mut now = 100;
        for expected_wait in [30, 60, 120, 240, 480] {
            assert_eq!(
                client.flush(now + expected_wait - 1).unwrap().len(),
                0,
                "must not retransmit before the backed-off deadline"
            );
            now += expected_wait;
            let resend = client.flush(now).unwrap();
            assert_eq!(resend.len(), 1);
            assert_eq!(resend[0].sequence, 0);
        }

        // 930 ms have elapsed, far more than the old 12 x 30 ms budget, but
        // only five retransmissions were spent.
        assert_eq!(client.flush(now + 1).unwrap().len(), 0);
        assert_eq!(retransmission_timeout(RTO_MIN, 12), RETRANSMIT_MAX_BACKOFF);
        assert_eq!(retransmission_timeout(RTO_MAX, 12), RTO_MAX);

        // Total budget from initial send to Unreachable stays well under a
        // minute (~19 s at RTO_MIN) so a dead peer is not stuck for minutes.
        let mut total_wait = 0_u32;
        for attempt in 1..=MAX_RETRANSMITS {
            total_wait = total_wait.saturating_add(retransmission_timeout(RTO_MIN, attempt));
        }
        assert!(
            (10_000..=30_000).contains(&total_wait),
            "expected ~19s total retransmit budget, got {total_wait}ms"
        );
    }

    /// A push captured from the phone, replayed into a session resumed at the
    /// sequence numbers the capture was using.
    #[test]
    fn replays_a_captured_push() {
        let datagram = "78563412510000108b70170052010000200100001400000009040014120e120c1004320808ceb5cca2011001";
        let bytes: Vec<u8> = (0..datagram.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&datagram[i..i + 2], 16).expect("hex"))
            .collect();
        let segments = Segment::parse_all(&bytes, CONV);
        assert_eq!(segments.len(), 1);
        assert_eq!(segments[0].sequence, 338);

        // The peer is at sequence 338; this side was at 288.
        let mut peer = Session::resume(CONV, 288, 338);
        peer.input(&segments, 1_000).expect("input");
        let delivered = peer.poll().expect("payload delivered");
        assert_eq!(delivered.len(), 20);
        assert_eq!(delivered, segments[0].payload);
        assert_eq!(peer.expected_sequence(), 339);

        // Receipt must earn an acknowledgement back.
        let replies = peer.flush(1_001).expect("flush");
        assert_eq!(replies.len(), 1);
        assert_eq!(replies[0].command, Command::Ack);
        assert_eq!(replies[0].sequence, 338);
        assert_eq!(replies[0].unacknowledged, 339);
    }

    #[test]
    fn sequence_comparison_handles_wrap() {
        assert!(sequence_after(1, 0));
        assert!(!sequence_after(0, 0));
        assert!(!sequence_after(0, 1));
        // Wrapping forward is still "after".
        assert!(sequence_after(0, u32::MAX));
    }
}
