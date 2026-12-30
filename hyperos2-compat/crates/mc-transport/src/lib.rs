//! The transport layer of the `lyra` stack.
//!
//! What has been confirmed from captures on this network:
//!
//! * the link layer is **KCP over UDP** with connection id `0x12345678`, and a
//!   datagram may carry several segments back to back;
//! * each segment payload is a four-byte envelope header followed by a body, and
//!   message kinds `9` (periodic, plaintext) and `41` (encrypted) have been seen;
//! * the file-transfer service does **not** run here — it uses its own TCP
//!   connections (`lyra-micont-ch`), while KCP carries link traffic.
//!
//! So this crate holds the codecs that are pinned by captures: the KCP segment
//! format lives in [`mc_proto::kcp`], the message envelope in [`link`], and
//! [`capture`] reads datagrams back out of a libpcap file so the same code that
//! produced the test vectors can inspect the next capture.
//!
//! [`session`] is the state machine around them: sequence numbers,
//! acknowledgements, timeout-driven retransmission and in-order delivery. It
//! deliberately has no congestion control, because the captures show
//! `nfastresend=0` and a steady window with no congestion to learn from.

pub mod capture;
pub mod channel;
pub mod endpoint;
pub mod fragment;
pub mod link;
pub mod session;

/// Crate name, used by `mcl crates` to describe the crate inventory.
pub const CRATE: &str = "mc-transport";

/// One-line description of the responsibility this crate owns.
pub const ROLE: &str =
    "Owns TCP endpoints, KCP-style reliable delivery, frame encryption and MTU negotiation.";
