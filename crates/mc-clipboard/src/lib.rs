//! Cross-device clipboard bridge.
//!
//! Translates `universalClipboard` topic messages to and from the macOS pasteboard.
//!
//! Owned by milestone M9.

/// Crate name, used by `mcl crates` to describe the crate inventory.
pub const CRATE: &str = "mc-clipboard";

/// One-line description of the responsibility this crate owns.
pub const ROLE: &str =
    "Translates `universalClipboard` topic messages to and from the macOS pasteboard.";
