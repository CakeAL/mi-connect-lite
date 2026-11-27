//! `ExpressChannel` data records and authenticated payload decoding.
//!
//! TCP ingress can capture complete records. Decoding each payload requires
//! the Express transfer key negotiated by the service.

pub mod crypto;
pub mod ingress;
pub mod live;
pub mod receiver;
pub mod stream;

/// Crate name, used by `mcl crates` to describe the crate inventory.
pub const CRATE: &str = "mc-express";

/// One-line description of the responsibility this crate owns.
pub const ROLE: &str = "Moves files over a service channel with raw and streamed packet types, chunking and progress reporting.";
