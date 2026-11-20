//! lyra device identity and trust material.
//!
//! Derives the local device id, imports trust credentials from the vendor app and drives the authentication handshake.
//!
//! Owned by milestone M3.

/// Crate name, used by `mcl crates` to describe the crate inventory.
pub const CRATE: &str = "mc-identity";

/// One-line description of the responsibility this crate owns.
pub const ROLE: &str = "Derives the local device id, imports trust credentials from the vendor app and drives the authentication handshake.";
