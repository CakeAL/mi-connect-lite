//! Pure wire codecs for the Xiaomi `HyperConnect` (`lyra`) protocol.
//!
//! Encodes and decodes TLV nodes, lyra frame headers and mDNS app data, with no I/O and no async runtime.
//!
//! Owned by milestone M1.

/// Crate name, used by `mcl crates` to describe the crate inventory.
pub const CRATE: &str = "mc-proto";

/// One-line description of the responsibility this crate owns.
pub const ROLE: &str = "Encodes and decodes TLV nodes, lyra frame headers and mDNS app data, with no I/O and no async runtime.";
