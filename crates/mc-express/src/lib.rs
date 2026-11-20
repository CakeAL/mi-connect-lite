//! `ExpressChannel`: the file-transfer service.
//!
//! What the captures establish:
//!
//! * the control conversation (offer, accept, metadata) runs over the lyra link,
//!   inside the encrypted message envelope — nothing about it is visible yet;
//! * the file bytes travel over separate TCP connections the **phone opens to
//!   this Mac**, eight of them in the capture, which is the `data_conns=8` the
//!   channel specification reports;
//! * those bytes are encrypted: the first 64 KB has 8.00 bits per byte of entropy
//!   and no file magic appears anywhere.
//!
//! So this crate currently covers the part that is understood — [`ingress`], the
//! server side of the data connections — and stops where the key becomes
//! necessary. Sending and decrypting wait on the link key exchange.

pub mod ingress;
pub mod receiver;

/// Crate name, used by `mcl crates` to describe the crate inventory.
pub const CRATE: &str = "mc-express";

/// One-line description of the responsibility this crate owns.
pub const ROLE: &str = "Moves files over a service channel with raw and streamed packet types, chunking and progress reporting.";
