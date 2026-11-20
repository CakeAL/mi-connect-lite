//! `ServiceChannel`: which service a link is carrying.
//!
//! A lyra link can carry several services at once — file transfer, clipboard,
//! screen mirroring — and each runs over its own channel with its own pair of
//! channel ids and its own data sockets.
//!
//! The lifecycle is modelled in [`manager`]. What is *not* here is the wire
//! encoding of the create, confirm and negotiate messages: they travel inside the
//! encrypted link envelope, so their bytes are unknown. The lifecycle, its
//! invariants and the channel MTU are known from the vendor log, and those are
//! what this crate holds until the link can be decrypted.

pub mod manager;

/// Crate name, used by `mcl crates` to describe the crate inventory.
pub const CRATE: &str = "mc-channel";

/// One-line description of the responsibility this crate owns.
pub const ROLE: &str =
    "Creates and confirms service channels, negotiates capabilities and maps channel ids.";
