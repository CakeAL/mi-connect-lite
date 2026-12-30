//! Discovery for the Xiaomi `HyperConnect` (`lyra`) stack.
//!
//! lyra finds peers over multicast DNS under the `_lyra-mdns._udp` service type.
//! This crate implements just enough of mDNS to browse for those peers and to
//! publish this Mac as one, without pulling in a full responder stack:
//!
//! * [`wire`] builds and reads the DNS messages (uses `hickory-proto` for the
//!   wire format, so name compression and record encoding are not re-invented);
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
pub mod peer;
pub mod responder;
pub mod socket;
pub mod wire;

/// Crate name, used by `mcl crates` to describe the crate inventory.
pub const CRATE: &str = "mc-discovery";

/// One-line description of the responsibility this crate owns.
pub const ROLE: &str = "Browses and advertises the `_lyra-mdns._udp` mDNS service and maintains the peer device model.";
