//! Pure wire codecs for the Xiaomi `HyperConnect` (`lyra`) protocol.
//!
//! This crate holds only what can be encoded and decoded without touching the
//! network, the filesystem or a clock, so every rule here is unit-testable.
//! Everything is derived from the installed vendor app: its own log records
//! (`~/Library/com.xiaomi.hyperConnect/Caches/Logs/lyra`) and its native
//! frameworks. Each module documents the exact evidence its rules rest on, and
//! anything still unknown is left opaque rather than guessed at.
//!
//! Modules:
//!
//! * [`did`] — the long and short device id forms and the mapping between them.
//! * [`discovery`] — mDNS naming, the `appdata` TXT record and its observed sizes.
//! * [`express`] — the file-transfer service name and packet vocabulary.
//! * [`pb`] — the protobuf subset the cloud device-messaging channel uses.
//! * [`checksum`] — Adler-32, the checksum that channel appends to every packet.
//! * [`kcp`] — the KCP segment format the link layer uses over UDP.
//! * [`platform`] — the compile-time platform strings peers see on the wire.
//! * [`trust`] — the trust levels carried in frames.
//!
//! ```
//! use mc_proto::did::{DidLong, DidShort};
//!
//! let phone = DidLong::parse("Gis8TVpr").unwrap();
//! assert_eq!(phone.short(), DidShort::parse("1A2B3C4D").unwrap());
//! ```

pub mod announce;
pub mod channel;
pub mod checksum;
pub mod did;
pub mod discovery;
pub mod express;
pub mod express_frame;
pub mod file_send;
pub mod hello;
pub mod kcp;
pub mod link_upgrade;
pub mod logical;
pub mod message_center;
pub mod pb;
pub mod platform;
pub mod trust;

/// Crate name, used by `mcl crates` to describe the crate inventory.
pub const CRATE: &str = "mc-proto";

/// One-line description of the responsibility this crate owns.
pub const ROLE: &str = "Encodes and decodes TLV nodes, lyra frame headers and mDNS app data, with no I/O and no async runtime.";
