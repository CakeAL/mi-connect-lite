//! Discovery for the Xiaomi `HyperConnect` (`lyra`) stack.
//!
//! lyra finds peers over multicast DNS under the `_lyra-mdns._udp` service type.
//! This crate implements just enough of mDNS to browse for those peers and to
//! publish this Mac as one, without pulling in a full responder stack:
//!
//! * [`dns`] encodes and decodes the RFC 1035 / RFC 6762 mDNS subset without
//!   pulling in an external DNS crate;
//! * [`wire`] builds and reads lyra discovery messages on top of [`dns`];
//! * [`peer`] accumulates records into a peer table;
//! * [`browser`] runs the question/answer loop;
//! * [`responder`] answers questions for the instance this Mac publishes.
//!
//! ```no_run
//! use std::time::Duration;
//! use mc_discovery::browser::Browser;
//!
//! let mut browser = Browser::new()?;
//! let peers = browser.run_for(Duration::from_secs(5))?;
//! println!("{} peer(s)", peers.len());
//! # Ok::<(), std::io::Error>(())
//! ```

pub mod browser;
pub mod dns;
pub mod peer;
pub mod responder;
pub mod socket;
pub mod wire;

/// Crate name, used by `mcl crates` to describe the crate inventory.
pub const CRATE: &str = "mc-discovery";

/// One-line description of the responsibility this crate owns.
pub const ROLE: &str = "Browses and advertises the `_lyra-mdns._udp` mDNS service and maintains the peer device model.";
