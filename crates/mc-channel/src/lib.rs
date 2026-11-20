//! `ServiceChannel`: which service a link is carrying.
//!
//! A lyra link can carry several services at once — file transfer, clipboard,
//! screen mirroring — and each runs over its own channel with its own pair of
//! channel ids and its own data sockets.
//!
//! The lifecycle is modelled in [`manager`]. The lifecycle invariants and
//! channel MTU are defined here for interoperability across service channels.

pub mod manager;

/// Crate name, used by `mcl crates` to describe the crate inventory.
pub const CRATE: &str = "mc-channel";

/// One-line description of the responsibility this crate owns.
pub const ROLE: &str =
    "Creates and confirms service channels, negotiates capabilities and maps channel ids.";
