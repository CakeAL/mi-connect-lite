//! Echo-safe clipboard synchronization bridge.
//!
//! Tracks SHA-256 digests of the last seen local pasteboard text and the last
//! remote text applied locally, preventing infinite echo loops and filtering
//! sensitive (password manager / transient) pasteboard entries.

use std::io;

use sha2::{Digest, Sha256};

use crate::codec::{BroadcastMessage, ClipPacket, CodecError};
use crate::pasteboard::Pasteboard;

/// Error from the clipboard synchronization bridge.
#[derive(Debug, thiserror::Error)]
pub enum SyncError {
    /// Pasteboard I/O error.
    #[error("pasteboard I/O: {0}")]
    Io(#[from] io::Error),
    /// Wire codec error.
    #[error(transparent)]
    Codec(#[from] CodecError),
}

/// Stateful bridge between a local [`Pasteboard`] and `universalClipboard` packets.
pub struct ClipboardBridge<P> {
    local_did: String,
    pasteboard: P,
    next_seq: u64,
    last_digest: Option<[u8; 32]>,
}

impl<P: Pasteboard> ClipboardBridge<P> {
    /// Initializes the bridge and snapshots the current pasteboard so startup
    /// does not immediately broadcast stale pre-existing clipboard contents.
    pub fn new(local_did: impl Into<String>, pasteboard: P) -> io::Result<Self> {
        let initial = pasteboard
            .read_text()?
            .filter(|t| !t.is_empty())
            .map(|t| sha256(t.as_bytes()));
        Ok(Self {
            local_did: local_did.into(),
            pasteboard,
            next_seq: 1,
            last_digest: initial,
        })
    }

    /// Borrows the underlying pasteboard.
    #[must_use]
    pub const fn pasteboard(&self) -> &P {
        &self.pasteboard
    }

    /// Checks whether local clipboard text changed and returns a [`ClipPacket`]
    /// to send to connected peers.
    ///
    /// Returns `Ok(None)` when the clipboard is unchanged, empty, echoes the
    /// last remote write, or carries a concealed/transient marker.
    pub fn poll_local(&mut self) -> io::Result<Option<ClipPacket>> {
        let Some(text) = self.pasteboard.read_text()? else {
            return Ok(None);
        };
        if text.is_empty() {
            return Ok(None);
        }
        let digest = sha256(text.as_bytes());
        if self.last_digest == Some(digest) {
            return Ok(None);
        }
        self.last_digest = Some(digest);
        if self.pasteboard.is_sensitive() {
            return Ok(None);
        }

        let broadcast = BroadcastMessage::from_text(&text);
        let (base, extend) = broadcast.encode();
        let full_text = broadcast.needs_channel_pull.then_some(text);
        let seq = self.next_seq;
        self.next_seq = self.next_seq.wrapping_add(1);
        Ok(Some(ClipPacket {
            sequence: seq,
            source_did: self.local_did.clone(),
            base,
            extend,
            full_text,
        }))
    }

    /// Applies an incoming remote [`ClipPacket`] to the local pasteboard.
    ///
    /// Returns `Ok(Some(text))` when new text was written locally, or `Ok(None)`
    /// when the packet originated from ourselves or duplicates the current text.
    pub fn apply_remote_packet(
        &mut self,
        packet: &ClipPacket,
    ) -> Result<Option<String>, SyncError> {
        if !packet.source_did.is_empty() && packet.source_did.eq_ignore_ascii_case(&self.local_did)
        {
            return Ok(None);
        }
        let text = if let Some(full) = &packet.full_text {
            full.clone()
        } else {
            let broadcast = BroadcastMessage::decode(&packet.base, &packet.extend)?;
            broadcast.preferred_text()?
        };
        self.apply_remote_text(&text)
    }

    /// Applies a raw `BroadcastCodec` `(base, extend)` pair received from a topic broadcast.
    pub fn apply_remote_broadcast(
        &mut self,
        base: &[u8],
        extend: &[u8],
    ) -> Result<Option<String>, SyncError> {
        let broadcast = BroadcastMessage::decode(base, extend)?;
        let text = broadcast.preferred_text()?;
        self.apply_remote_text(&text)
    }

    fn apply_remote_text(&mut self, text: &str) -> Result<Option<String>, SyncError> {
        if text.is_empty() {
            return Ok(None);
        }
        let digest = sha256(text.as_bytes());
        if self.last_digest == Some(digest) {
            return Ok(None);
        }
        self.pasteboard.write_text(text)?;
        self.last_digest = Some(digest);
        Ok(Some(text.to_owned()))
    }
}

fn sha256(bytes: &[u8]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hasher.finalize().into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pasteboard::MemoryPasteboard;

    #[test]
    fn skips_stale_initial_content_and_suppresses_echo_loops() {
        let pb = MemoryPasteboard::new();
        pb.set(Some("pre-existing"), false);
        let mut mac = ClipboardBridge::new("0F1E2D3C", pb).unwrap();

        // Stale content on startup is not broadcast.
        assert_eq!(mac.poll_local().unwrap(), None);

        // User copies a password -> sensitive -> suppressed!
        mac.pasteboard().set(Some("hunter2-secret"), true);
        assert_eq!(mac.poll_local().unwrap(), None);

        // User copies normal text -> broadcast!
        mac.pasteboard().set(Some("https://xiaomi.com"), false);
        let pkt = mac.poll_local().unwrap().unwrap();
        assert_eq!(pkt.sequence, 1);
        assert_eq!(pkt.source_did, "0F1E2D3C");
        assert_eq!(pkt.full_text, None);
        // Second poll with same text -> no duplicate!
        assert_eq!(mac.poll_local().unwrap(), None);

        // Remote peer receives it and applies locally without echoing back!
        let peer_pb = MemoryPasteboard::new();
        let mut peer = ClipboardBridge::new("1A2B3C4D", peer_pb).unwrap();
        assert_eq!(
            peer.apply_remote_packet(&pkt).unwrap(),
            Some("https://xiaomi.com".to_owned())
        );
        assert_eq!(
            peer.pasteboard().read_text().unwrap(),
            Some("https://xiaomi.com".to_owned())
        );
        // Peer polling immediately after applying remote write must NOT echo back!
        assert_eq!(peer.poll_local().unwrap(), None);

        // Large text (> 3072B) carries needs_channel_pull=true + full_text on direct channel.
        let large = "长文本测试".repeat(400);
        peer.pasteboard().set(Some(&large), false);
        let big_pkt = peer.poll_local().unwrap().unwrap();
        assert!(big_pkt.full_text.is_some());
        assert_eq!(
            mac.apply_remote_packet(&big_pkt).unwrap(),
            Some(large.clone())
        );
        assert_eq!(mac.poll_local().unwrap(), None);
    }
}
