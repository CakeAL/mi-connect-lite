//! Pure-Rust `HyperConnect` `LiveScreen` (秒享桌面 / `PhoneMirror`) protocol primitives:
//!
//! * [`wire`] encodes and decodes the 5-byte `LiveScreen` channel envelopes and
//!   `duo.screen.*` Protobuf messages;
//! * [`ts_demux`] parses RTP + MPEG-2 Transport Streams (`PAT`/`PMT`/`PES`)
//!   into Annex-B H.264 / HEVC video and WFD audio access units;
//! * [`wfd_rtsp`] runs the Wi-Fi Display 1.0 (`MiPlay` WFD) RTSP/1.0 client over TCP
//!   (with TCP interleaved or UDP RTP transport);
//! * [`input`] maps a host window's pointer events onto phone coordinates and
//!   Android keys, shared by every client UI.

pub mod access_unit;
pub mod audio;
pub mod input;
pub mod ts_demux;
pub mod wfd_rtsp;
pub mod wire;

/// Crate name, used by `mcl crates` to describe the crate inventory.
pub const CRATE: &str = "mc-mirror";

/// One-line description of the responsibility this crate owns.
pub const ROLE: &str = "Implements LiveScreen duo.screen.* Protobuf codecs, WFD RTSP/1.0 client, and MPEG-2 TS video demuxing.";
