//! `ExpressChannel` file transfer.
//!
//! Moves files over a service channel with raw and streamed packet types, chunking and progress reporting.
//!
//! Owned by milestone M6 (receive), M8 (send).

/// Crate name, used by `mcl crates` to describe the crate inventory.
pub const CRATE: &str = "mc-express";

/// One-line description of the responsibility this crate owns.
pub const ROLE: &str = "Moves files over a service channel with raw and streamed packet types, chunking and progress reporting.";
