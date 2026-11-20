//! Transport layer for lyra channels.
//!
//! Owns TCP endpoints, KCP-style reliable delivery, frame encryption and MTU negotiation.
//!
//! Owned by milestone M4.

/// Crate name, used by `mcl crates` to describe the crate inventory.
pub const CRATE: &str = "mc-transport";

/// One-line description of the responsibility this crate owns.
pub const ROLE: &str =
    "Owns TCP endpoints, KCP-style reliable delivery, frame encryption and MTU negotiation.";
