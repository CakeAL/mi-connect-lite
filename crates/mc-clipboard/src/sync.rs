//! Echo-safe clipboard synchronization bridge.
//!
//! Tracks SHA-256 digests of the last seen local pasteboard text and the last
//! remote text applied locally, preventing infinite echo loops and filtering
//! sensitive (password manager / transient) pasteboard entries.

use std::collections::VecDeque;
use std::io;

use sha2::{Digest, Sha256};

use crate::codec::{
    BroadcastMessage, ClipChannelMessage, ClipPacket, ClipboardItem, CodecError,
    MAX_CLIPBOARD_ITEM_BYTES,
};
use crate::pasteboard::Pasteboard;

/// Maximum number of recent lazy-pull outbound items retained in memory.
const MAX_CACHED_LAZY_ITEMS: usize = 4;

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
    last_seq_num: Option<u32>,
    lazy_items: VecDeque<(u8, ClipboardItem)>,
}

impl<P: Pasteboard> ClipboardBridge<P> {
    /// Initializes the bridge and snapshots the current pasteboard so startup
    /// does not immediately broadcast stale pre-existing clipboard contents.
    ///
    /// The first sequence id is seeded from the current time instead of
    /// starting at 1: `HyperOS`'s `UniClip` derives its session id from
    /// `<did>_<sequence>`, so a fixed per-process start would repeat after an
    /// app restart and its duplicate filter can discard the first copy.
    pub fn new(local_did: impl Into<String>, pasteboard: P) -> io::Result<Self> {
        Self::new_with_sequence(local_did, pasteboard, fresh_sequence())
    }

    fn new_with_sequence(
        local_did: impl Into<String>,
        pasteboard: P,
        next_seq: u64,
    ) -> io::Result<Self> {
        let seq_num = pasteboard.sequence_number();
        let initial = pasteboard
            .read_text()?
            .filter(|t| !t.is_empty())
            .map(|t| sha256(t.as_bytes()));
        Ok(Self {
            local_did: local_did.into(),
            pasteboard,
            next_seq,
            last_digest: initial,
            last_seq_num: seq_num,
            lazy_items: VecDeque::new(),
        })
    }

    /// Initializes the bridge without failing if the system clipboard is
    /// temporarily locked by another application (common on Windows during
    /// startup when RDP, a browser, or a clipboard manager holds `OpenClipboard`).
    #[must_use]
    pub fn new_best_effort(local_did: impl Into<String>, pasteboard: P) -> Self {
        let seq_num = pasteboard.sequence_number();
        let initial = pasteboard
            .read_text()
            .ok()
            .flatten()
            .filter(|t| !t.is_empty())
            .map(|t| sha256(t.as_bytes()));
        Self {
            local_did: local_did.into(),
            pasteboard,
            next_seq: fresh_sequence(),
            last_digest: initial,
            last_seq_num: seq_num,
            lazy_items: VecDeque::new(),
        }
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
        let Some((text, digest)) = self.take_local_change()? else {
            return Ok(None);
        };
        Ok(Some(self.build_local_packet(&text, digest)))
    }

    /// Returns newly copied local text after applying the same sensitivity and
    /// echo checks as [`Self::poll_local`].
    ///
    /// Used by transports with their own text framing, such as the mirror
    /// protocol's `ProtoClipboard` message.
    pub fn poll_local_text(&mut self) -> io::Result<Option<String>> {
        Ok(self.take_local_change()?.map(|(text, _)| text))
    }

    fn take_local_change(&mut self) -> io::Result<Option<(String, [u8; 32])>> {
        let current_seq = self.pasteboard.sequence_number();
        if current_seq.is_some() && current_seq == self.last_seq_num {
            return Ok(None);
        }
        let Some(text) = self.pasteboard.read_text()? else {
            self.last_seq_num = current_seq;
            return Ok(None);
        };
        if text.is_empty() {
            self.last_seq_num = current_seq;
            return Ok(None);
        }
        let digest = sha256(text.as_bytes());
        if self.last_digest == Some(digest) {
            self.last_seq_num = current_seq;
            return Ok(None);
        }
        if self.pasteboard.is_sensitive() {
            self.last_digest = Some(digest);
            self.last_seq_num = current_seq;
            return Ok(None);
        }
        self.last_digest = Some(digest);
        self.last_seq_num = current_seq;
        Ok(Some((text, digest)))
    }

    /// Encodes a host-supplied local clipboard text into a [`ClipPacket`] while
    /// maintaining SHA-256 deduplication and incrementing `sequence_id` (`1..=127`).
    ///
    /// Used when the host application (e.g. Swift `NSPasteboard.general`) observes
    /// clipboard changes in-process without spawning `pbpaste` / `osascript`.
    pub fn push_local_text(&mut self, text: &str) -> Option<ClipPacket> {
        if text.is_empty() {
            return None;
        }
        let digest = sha256(text.as_bytes());
        if self.last_digest == Some(digest) {
            return None;
        }
        Some(self.build_local_packet(text, digest))
    }

    /// Stages a local image payload (bounded by [`MAX_CLIPBOARD_ITEM_BYTES`]) and
    /// returns a `needs_channel_pull = true` broadcast [`ClipPacket`].
    pub fn push_local_image(&mut self, mime: &str, bytes: &[u8]) -> Option<ClipPacket> {
        if bytes.is_empty() || bytes.len() > MAX_CLIPBOARD_ITEM_BYTES {
            return None;
        }
        let digest = sha256(bytes);
        if self.last_digest == Some(digest) {
            return None;
        }
        self.last_digest = Some(digest);
        let seq = self.next_seq;
        self.next_seq = (self.next_seq % 127) + 1;
        let seq_id = u8::try_from(((seq - 1) % 127) + 1).unwrap_or(1);
        let item = ClipboardItem::Image {
            mime: mime.to_owned(),
            bytes: bytes.to_vec(),
        };
        let broadcast = BroadcastMessage::lazy_pull(seq_id, item.mime_codes());
        let (base, extend) = broadcast.encode();
        self.cache_lazy_item(seq_id, item);
        Some(ClipPacket {
            sequence: seq,
            source_did: self.local_did.clone(),
            base,
            extend,
            full_text: None,
        })
    }

    /// Answers an inbound [`ClipChannelMessage::PullRequest`] from the retained cache.
    #[must_use]
    pub fn serve_pull_request(&self, version: u8) -> ClipChannelMessage {
        let ver = version & 0x7f;
        let Some((_, item)) = self.lazy_items.iter().rev().find(|(v, _)| *v == ver) else {
            return ClipChannelMessage::Error {
                version: ver,
                message: "clipboard item unavailable or expired".to_owned(),
            };
        };
        ClipChannelMessage::PullResponse {
            version: ver,
            mime: item.mime().to_owned(),
            data: item.primary_bytes().to_vec(),
        }
    }

    /// Applies a lazy-pulled [`ClipChannelMessage::PullResponse`] with SHA-256 anti-loop dedup.
    pub fn apply_pulled_response(
        &mut self,
        mime: &str,
        data: &[u8],
    ) -> Result<Option<ClipboardItem>, SyncError> {
        if data.is_empty() || data.len() > MAX_CLIPBOARD_ITEM_BYTES {
            return Ok(None);
        }
        let digest = sha256(data);
        if self.last_digest == Some(digest) {
            return Ok(None);
        }
        let item = if mime.starts_with("image/") {
            self.pasteboard.write_image(mime, data)?;
            ClipboardItem::Image {
                mime: mime.to_owned(),
                bytes: data.to_vec(),
            }
        } else if mime.contains("html") {
            let html = String::from_utf8(data.to_vec()).map_err(|_| CodecError::InvalidUtf8)?;
            self.pasteboard.write_text(&html)?;
            ClipboardItem::Html { html, plain: None }
        } else {
            let text = String::from_utf8(data.to_vec()).map_err(|_| CodecError::InvalidUtf8)?;
            self.pasteboard.write_text(&text)?;
            ClipboardItem::PlainText(text)
        };
        self.last_digest = Some(digest);
        self.last_seq_num = self.pasteboard.sequence_number();
        Ok(Some(item))
    }

    fn cache_lazy_item(&mut self, version: u8, item: ClipboardItem) {
        self.lazy_items.retain(|(v, _)| *v != version);
        while self.lazy_items.len() >= MAX_CACHED_LAZY_ITEMS {
            self.lazy_items.pop_front();
        }
        self.lazy_items.push_back((version, item));
    }

    fn build_local_packet(&mut self, text: &str, digest: [u8; 32]) -> ClipPacket {
        self.last_digest = Some(digest);
        let seq = self.next_seq;
        self.next_seq = (self.next_seq % 127) + 1;
        let seq_id = u8::try_from(((seq - 1) % 127) + 1).unwrap_or(1);
        let broadcast = BroadcastMessage::from_text_with_sequence(text, seq_id);
        let (base, extend) = broadcast.encode();
        let full_text = if broadcast.needs_channel_pull {
            self.cache_lazy_item(seq_id, ClipboardItem::PlainText(text.to_owned()));
            Some(text.to_owned())
        } else {
            None
        };
        ClipPacket {
            sequence: seq,
            source_did: self.local_did.clone(),
            base,
            extend,
            full_text,
        }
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

    /// Writes `text` to the local pasteboard with the platform's local-only
    /// marker (when supported) and records its SHA-256 digest so subsequent
    /// local polling will not echo it back to connected peers.
    pub fn apply_local_text_without_echo(&mut self, text: &str) -> Result<bool, SyncError> {
        if text.is_empty() {
            return Ok(false);
        }
        let digest = sha256(text.as_bytes());
        if self.last_digest == Some(digest) {
            return Ok(false);
        }
        self.pasteboard.write_text_local_only(text)?;
        self.last_digest = Some(digest);
        self.last_seq_num = self.pasteboard.sequence_number();
        Ok(true)
    }

    /// Writes remote text locally without echoing it back to the peer.
    pub fn apply_remote_text(&mut self, text: &str) -> Result<Option<String>, SyncError> {
        if text.is_empty() {
            return Ok(None);
        }
        let digest = sha256(text.as_bytes());
        if self.last_digest == Some(digest) {
            return Ok(None);
        }
        self.pasteboard.write_text(text)?;
        self.last_digest = Some(digest);
        self.last_seq_num = self.pasteboard.sequence_number();
        Ok(Some(text.to_owned()))
    }
}

fn fresh_sequence() -> u64 {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    ((now.as_nanos() % 127) as u64) + 1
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
        let mut mac = ClipboardBridge::new_with_sequence("0F1E2D3C", pb, 1).unwrap();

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
        let mut peer = ClipboardBridge::new_with_sequence("1A2B3C4D", peer_pb, 1).unwrap();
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

    #[test]
    fn raw_text_poll_and_remote_write_preserve_the_same_echo_filter() {
        let pb = MemoryPasteboard::new();
        let mut bridge = ClipboardBridge::new_with_sequence("TESTMAC1", pb, 1).unwrap();
        bridge.pasteboard().set(Some("电脑文本"), false);

        assert_eq!(
            bridge.poll_local_text().unwrap().as_deref(),
            Some("电脑文本")
        );
        assert_eq!(bridge.poll_local_text().unwrap(), None);

        assert_eq!(
            bridge.apply_remote_text("手机文本").unwrap().as_deref(),
            Some("手机文本")
        );
        assert_eq!(bridge.poll_local_text().unwrap(), None);
    }

    #[test]
    fn consecutive_local_copies_increment_sequence_id_and_push_suppresses_echo() {
        use crate::pasteboard::NoopPasteboard;

        let pb = MemoryPasteboard::new();
        let mut bridge = ClipboardBridge::new_with_sequence("53CA9587", pb, 1).unwrap();

        let mut seq_ids = Vec::new();
        for text in ["copy one", "copy two", "copy three"] {
            bridge.pasteboard().set(Some(text), false);
            let pkt = bridge.poll_local().unwrap().unwrap();
            seq_ids.push(pkt.base[0] >> 1);
        }
        assert_eq!(seq_ids, vec![1, 2, 3]);

        // NoopPasteboard + push_local_text: external clipboard changes work and remote writes suppress echo.
        let mut external =
            ClipboardBridge::new_with_sequence("53CA9587", NoopPasteboard::new(), 1).unwrap();
        let pkt1 = external.push_local_text("first host copy").unwrap();
        assert_eq!(pkt1.base[0] >> 1, 1);
        assert_eq!(external.push_local_text("first host copy"), None);
        let pkt2 = external.push_local_text("second host copy").unwrap();
        assert_eq!(pkt2.base[0] >> 1, 2);

        let remote_msg = BroadcastMessage::from_text_with_sequence("from xiaomi", 9);
        let (base, extend) = remote_msg.encode();
        assert_eq!(
            external.apply_remote_broadcast(&base, &extend).unwrap(),
            Some("from xiaomi".to_owned())
        );
        // Echo of remote text must be ignored.
        assert_eq!(external.push_local_text("from xiaomi"), None);
    }

    #[test]
    fn unchanged_sequence_number_short_circuits_clipboard_reads() {
        let pb = MemoryPasteboard::new();
        pb.set(Some("initial"), false);
        let mut bridge = ClipboardBridge::new_with_sequence("WIN12345", pb, 1).unwrap();
        assert_eq!(bridge.pasteboard().read_count(), 1);

        // 100 idle polls must perform ZERO pasteboard reads when seq is unchanged.
        for _ in 0..100 {
            assert_eq!(bridge.poll_local().unwrap(), None);
        }
        assert_eq!(bridge.pasteboard().read_count(), 1);

        // Changing the clipboard bumps the sequence number and triggers exactly one read.
        bridge.pasteboard().set(Some("updated"), false);
        assert!(bridge.poll_local().unwrap().is_some());
        assert_eq!(bridge.pasteboard().read_count(), 2);

        // Remote writes update the stored sequence number so subsequent polls stay zero-read.
        assert!(bridge.apply_remote_text("from phone").unwrap().is_some());
        for _ in 0..20 {
            assert_eq!(bridge.poll_local().unwrap(), None);
        }
        assert_eq!(bridge.pasteboard().read_count(), 2);
    }

    #[test]
    fn lazy_pull_serves_long_utf8_text_and_png_images_without_echo() {
        let mut sender =
            ClipboardBridge::new_with_sequence("SEND1111", MemoryPasteboard::new(), 1).unwrap();
        let mut receiver =
            ClipboardBridge::new_with_sequence("RECV2222", MemoryPasteboard::new(), 1).unwrap();

        // > 3072 B UTF-8 text
        let long_text = "跨设备长文本懒加载测试🚀".repeat(200);
        assert!(long_text.len() > 3072);
        let pkt = sender.push_local_text(&long_text).unwrap();
        let version = pkt.base[0] >> 1;
        let resp = sender.serve_pull_request(version);
        let ClipChannelMessage::PullResponse { mime, data, .. } = resp else {
            panic!("expected PullResponse");
        };
        let applied = receiver.apply_pulled_response(&mime, &data).unwrap();
        assert_eq!(applied, Some(ClipboardItem::PlainText(long_text.clone())));
        assert_eq!(receiver.push_local_text(&long_text), None);

        // PNG image lazy pull
        let png = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 42, 43];
        let img_pkt = sender.push_local_image("image/png", &png).unwrap();
        let img_ver = img_pkt.base[0] >> 1;
        assert_eq!(img_pkt.base[0] & 1, 1); // needs_channel_pull = true
        let img_resp = sender.serve_pull_request(img_ver);
        let ClipChannelMessage::PullResponse { mime, data, .. } = img_resp else {
            panic!("expected PullResponse for image");
        };
        assert_eq!(mime, "image/png");
        let applied_img = receiver.apply_pulled_response(&mime, &data).unwrap();
        assert_eq!(
            applied_img,
            Some(ClipboardItem::Image {
                mime: "image/png".to_owned(),
                bytes: png.clone(),
            })
        );
        assert_eq!(
            receiver.pasteboard().read_image().unwrap(),
            Some(("image/png".to_owned(), png.clone()))
        );
        assert_eq!(receiver.push_local_image("image/png", &png), None);
    }
}
