//! `lyra` device identity: account material, device ids and the cloud channel.
//!
//! The networking layer will not start until an account sync has happened — the
//! vendor SDK answers a pairing-QR request with "Add device QR is unavailable
//! before Lyra account sync completes" — so identity is the gate everything else
//! waits behind. This crate covers the pieces that can be built and tested
//! without a live session:
//!
//! * [`account`] imports the Xiaomi account material the vendor app already
//!   stored in the login keychain;
//! * [`dm`] implements the framing and messages of the cloud device-messaging
//!   channel, which is how a device joins the account and receives pushes.
//!
//! Turning the imported material into a live session — minting a service token
//! and binding the channel — is the next step and does not live here yet.

pub mod account;
pub mod account_pair;
pub mod cloud_cert;
pub mod device_key;
pub mod dm;
pub mod logical_crypto;
pub mod pake;
pub mod pake_message;
pub mod passport;
pub mod socket_crypto;
pub mod tokens;
pub mod weaver;

/// Crate name, used by `mcl crates` to describe the crate inventory.
pub const CRATE: &str = "mc-identity";

/// One-line description of the responsibility this crate owns.
pub const ROLE: &str = "Derives the local device id, imports trust credentials from the vendor app and drives the authentication handshake.";
