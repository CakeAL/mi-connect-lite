//! Cross-device clipboard bridge.
//!
//! Translates `universalClipboard` (`dist_clipboard`) broadcast payloads to
//! and from the macOS pasteboard, with echo-loop suppression and sensitive
//! pasteboard filtering (passwords / concealed items are never synced).

#[cfg(windows)]
mod bitmap;
pub mod codec;
pub mod pasteboard;
pub mod sync;

/// Crate name, used by `mcl crates` to describe the crate inventory.
pub const CRATE: &str = "mc-clipboard";

/// One-line description of the responsibility this crate owns.
pub const ROLE: &str =
    "Translates `universalClipboard` topic messages to and from the macOS pasteboard.";
