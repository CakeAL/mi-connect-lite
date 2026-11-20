//! `CoreBluetooth` support for Xiaomi advertisements.
//!
//! Scans for the `FC66` service data the phone broadcasts and advertises the subset macOS permits.
//!
//! Owned by milestone M2 (scan), later milestones (advertise).

/// Crate name, used by `mcl crates` to describe the crate inventory.
pub const CRATE: &str = "mc-ble";

/// One-line description of the responsibility this crate owns.
pub const ROLE: &str = "Scans for the `FC66` service data the phone broadcasts and advertises the subset macOS permits.";
