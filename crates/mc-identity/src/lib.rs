//! `lyra` device identity: standalone account credentials, device ids and the cloud channel.
//!
//! * [`account`] manages standalone Xiaomi account credentials obtained via
//!   Passport QR login (`mcl login` / `account.json` under the per-user `mcl`
//!   configuration directory: `%APPDATA%\mcl` on Windows, `~/.config/mcl`
//!   elsewhere);
//! * [`cloud_cert`] enrolls a fresh P-256 device keypair and Xiaomi-signed X.509
//!   certificate chain into `identity.json` at that same location;
//! * [`storage`] migrates credentials that old Windows builds accidentally
//!   stored relative to their working directory;
//! * [`dm`] implements the framing and messages of the cloud device-messaging
//!   channel, which is how a device joins the account and receives pushes.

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
pub mod storage;
pub mod tokens;
pub mod trust;
pub mod weaver;

/// Crate name, used by `mcl crates` to describe the crate inventory.
pub const CRATE: &str = "mc-identity";

/// One-line description of the responsibility this crate owns.
pub const ROLE: &str = "Manages standalone account credentials, derives the local device id, enrolls cloud certificates and drives the authentication handshake.";
