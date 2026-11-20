//! Service discovery for the Xiaomi `HyperConnect` (`lyra`) stack.
//!
//! Browses and advertises the `_lyra-mdns._udp` mDNS service and maintains the peer device model.
//!
//! Owned by milestone M2.

/// Crate name, used by `mcl crates` to describe the crate inventory.
pub const CRATE: &str = "mc-discovery";

/// One-line description of the responsibility this crate owns.
pub const ROLE: &str = "Browses and advertises the `_lyra-mdns._udp` mDNS service and maintains the peer device model.";
