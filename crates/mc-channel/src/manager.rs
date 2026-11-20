//! Service channel lifecycle.
//!
//! A channel is how one service on this Mac talks to the same service on a peer.
//! The vendor log spells the order out:
//!
//! ```text
//! CreateChannel(device_id, service_name)
//! RtmChannelManagerStub::CreateChannel(app_name, app_signature)
//! NtbsOnChannelConfirm(chid)
//! ClientChannelListener::ConnectSocketServer(local, remote)
//! SendNegotiationMsg(peer_channel_id)
//! ```
//!
//! So: ask for a channel by peer and service, wait for the peer to confirm it,
//! agree a channel id on both sides, connect the data sockets, exchange one
//! negotiation message, and only then does the service carry traffic.
//!
//! What is known about the numbers:
//!
//! * the local and peer channel ids differ — the log distinguishes `chid` from
//!   `peer_channel_id`, so each side allocates its own;
//! * the channel MTU is 65280, matching `CHANNEL_MTU` in `mc-proto`;
//! * a channel can declare `support_sync_send`, which changes whether a send
//!   waits for the peer.
//!
//! What is *not* known is the wire encoding of the create/confirm/negotiate
//! messages: they travel inside the encrypted link envelope, which has not been
//! decrypted. So this module models the lifecycle and its invariants — the part
//! that can be written correctly today — and takes negotiation payloads as opaque
//! bytes.

use std::collections::BTreeMap;

use mc_proto::express::ServiceName;

/// Channel id as the peer and this side each number it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ChannelId(pub u32);

impl std::fmt::Display for ChannelId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// Where a channel is in its life.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChannelState {
    /// Requested, waiting for the peer to confirm.
    Creating,
    /// The peer confirmed and both ids are known; negotiation has not happened.
    Confirmed,
    /// Negotiation was sent or received; the service may carry traffic.
    Open,
    /// Closed by either side.
    Closed,
}

impl ChannelState {
    /// Whether the channel carries service traffic.
    #[must_use]
    pub fn is_open(&self) -> bool {
        matches!(self, Self::Open)
    }
}

/// What went wrong driving a channel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ChannelError {
    /// The local channel id is already in use.
    #[error("channel {0} is already in use")]
    DuplicateChannel(u32),
    /// No channel with that id.
    #[error("no channel {0}")]
    UnknownChannel(u32),
    /// The channel is not in a state where that step makes sense.
    #[error("channel {0} cannot go from {1:?} to {2:?}")]
    BadTransition(u32, ChannelState, ChannelState),
    /// The payload is larger than the channel MTU.
    #[error("{0} bytes exceeds the channel MTU")]
    TooLarge(usize),
}

/// One channel and what is known about it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Channel {
    /// This side's id.
    pub local: ChannelId,
    /// The peer's id, once it confirms.
    pub peer: Option<ChannelId>,
    /// Service name, `<app>:<service>`.
    pub service: ServiceName,
    /// Peer device id.
    pub device: String,
    /// Lifecycle position.
    pub state: ChannelState,
    /// Whether sends wait for the peer to acknowledge.
    pub sync_send: bool,
    /// The negotiation message, kept verbatim.
    pub negotiation: Vec<u8>,
}

impl Channel {
    /// Whether the channel can carry service traffic.
    #[must_use]
    pub fn is_open(&self) -> bool {
        self.state.is_open()
    }
}

/// All channels this side holds.
#[derive(Debug, Default)]
pub struct ChannelManager {
    channels: BTreeMap<u32, Channel>,
    next_id: u32,
}

impl ChannelManager {
    /// An empty manager; the first channel is id 1, because 0 reads as "unset".
    #[must_use]
    pub fn new() -> Self {
        Self {
            channels: BTreeMap::new(),
            next_id: 1,
        }
    }

    /// Number of channels held, closed ones included.
    #[must_use]
    pub fn len(&self) -> usize {
        self.channels.len()
    }

    /// Whether any channel is held.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.channels.is_empty()
    }

    /// Looks a channel up.
    #[must_use]
    pub fn get(&self, local: ChannelId) -> Option<&Channel> {
        self.channels.get(&local.0)
    }

    /// Channels that are open, in id order.
    pub fn open(&self) -> impl Iterator<Item = &Channel> {
        self.channels.values().filter(|channel| channel.is_open())
    }

    /// Requests a channel to a peer's service.
    pub fn create(
        &mut self,
        device: &str,
        service: ServiceName,
        sync_send: bool,
    ) -> Result<ChannelId, ChannelError> {
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1).max(1);
        if self.channels.contains_key(&id) {
            return Err(ChannelError::DuplicateChannel(id));
        }
        self.channels.insert(
            id,
            Channel {
                local: ChannelId(id),
                peer: None,
                service,
                device: device.to_owned(),
                state: ChannelState::Creating,
                sync_send,
                negotiation: Vec::new(),
            },
        );
        Ok(ChannelId(id))
    }

    /// Records the peer's confirmation and its channel id.
    pub fn confirm(&mut self, local: ChannelId, peer: ChannelId) -> Result<&Channel, ChannelError> {
        let channel = self
            .channels
            .get_mut(&local.0)
            .ok_or(ChannelError::UnknownChannel(local.0))?;
        if channel.state != ChannelState::Creating {
            return Err(ChannelError::BadTransition(
                local.0,
                channel.state,
                ChannelState::Confirmed,
            ));
        }
        channel.peer = Some(peer);
        channel.state = ChannelState::Confirmed;
        Ok(channel)
    }

    /// Records the negotiation message and opens the channel.
    pub fn negotiate(
        &mut self,
        local: ChannelId,
        payload: Vec<u8>,
    ) -> Result<&Channel, ChannelError> {
        if payload.len() > usize::try_from(mc_proto::express::CHANNEL_MTU).unwrap_or(usize::MAX) {
            return Err(ChannelError::TooLarge(payload.len()));
        }
        let channel = self
            .channels
            .get_mut(&local.0)
            .ok_or(ChannelError::UnknownChannel(local.0))?;
        if channel.state != ChannelState::Confirmed {
            return Err(ChannelError::BadTransition(
                local.0,
                channel.state,
                ChannelState::Open,
            ));
        }
        channel.negotiation = payload;
        channel.state = ChannelState::Open;
        Ok(channel)
    }

    /// Closes a channel. Closing twice is not an error, because either side may
    /// be the one to notice.
    pub fn close(&mut self, local: ChannelId) -> Result<&Channel, ChannelError> {
        let channel = self
            .channels
            .get_mut(&local.0)
            .ok_or(ChannelError::UnknownChannel(local.0))?;
        channel.state = ChannelState::Closed;
        Ok(channel)
    }

    /// Drops closed channels, returning how many were removed.
    pub fn prune(&mut self) -> usize {
        let before = self.channels.len();
        self.channels
            .retain(|_, channel| channel.state != ChannelState::Closed);
        before - self.channels.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn share() -> ServiceName {
        ServiceName::parse("1A2B3C4D:miLyraShareTransfer").expect("service")
    }

    #[test]
    fn a_channel_walks_the_lifecycle_the_log_shows() {
        let mut manager = ChannelManager::new();
        let id = manager.create("1A2B3C4D", share(), false).expect("creates");
        assert_eq!(id, ChannelId(1));
        assert_eq!(manager.get(id).unwrap().state, ChannelState::Creating);

        let channel = manager.confirm(id, ChannelId(7)).expect("confirms");
        assert_eq!(channel.peer, Some(ChannelId(7)));
        assert_eq!(channel.state, ChannelState::Confirmed);
        assert!(!channel.is_open(), "a confirmed channel has not negotiated");

        let channel = manager
            .negotiate(id, b"\x01\x02".to_vec())
            .expect("negotiates");
        assert!(channel.is_open());
        assert_eq!(channel.negotiation, b"\x01\x02");
        assert_eq!(manager.open().count(), 1);
    }

    #[test]
    fn each_side_numbers_its_own_channel() {
        let mut manager = ChannelManager::new();
        let mine = manager.create("1A2B3C4D", share(), false).expect("creates");
        let channel = manager.confirm(mine, ChannelId(42)).expect("confirms");
        // The log distinguishes chid from peer_channel_id, and they may differ.
        assert_ne!(channel.local, channel.peer.unwrap());
    }

    #[test]
    fn negotiating_before_confirming_is_refused() {
        let mut manager = ChannelManager::new();
        let id = manager.create("1A2B3C4D", share(), false).expect("creates");
        assert_eq!(
            manager.negotiate(id, Vec::new()),
            Err(ChannelError::BadTransition(
                id.0,
                ChannelState::Creating,
                ChannelState::Open
            ))
        );
    }

    #[test]
    fn confirming_twice_is_refused() {
        let mut manager = ChannelManager::new();
        let id = manager.create("1A2B3C4D", share(), false).expect("creates");
        manager.confirm(id, ChannelId(2)).expect("confirms");
        assert!(matches!(
            manager.confirm(id, ChannelId(3)),
            Err(ChannelError::BadTransition(..))
        ));
    }

    #[test]
    fn a_closed_channel_stops_carrying_traffic() {
        let mut manager = ChannelManager::new();
        let id = manager.create("1A2B3C4D", share(), false).expect("creates");
        manager.confirm(id, ChannelId(2)).expect("confirms");
        manager.negotiate(id, Vec::new()).expect("negotiates");
        manager.close(id).expect("closes");
        assert!(!manager.get(id).unwrap().is_open());
        assert_eq!(manager.open().count(), 0);
        // Closing again is fine: either side may notice first.
        manager.close(id).expect("closes twice");
    }

    #[test]
    fn closed_channels_are_pruned() {
        let mut manager = ChannelManager::new();
        let first = manager.create("a", share(), false).expect("creates");
        let second = manager.create("b", share(), false).expect("creates");
        manager.close(first).expect("closes");
        assert_eq!(manager.prune(), 1);
        assert_eq!(manager.len(), 1);
        assert!(manager.get(second).is_some());
    }

    #[test]
    fn ids_are_unique_and_never_reused_within_a_session() {
        let mut manager = ChannelManager::new();
        let first = manager.create("a", share(), false).expect("creates");
        let second = manager.create("b", share(), false).expect("creates");
        assert_ne!(first, second);
        manager.close(first).expect("closes");
        let third = manager.create("c", share(), false).expect("creates");
        assert_ne!(third, first, "a closed id is not handed out again");
    }

    #[test]
    fn an_oversized_negotiation_is_refused() {
        let mut manager = ChannelManager::new();
        let id = manager.create("a", share(), false).expect("creates");
        manager.confirm(id, ChannelId(2)).expect("confirms");
        let too_big = vec![0; mc_proto::express::CHANNEL_MTU as usize + 1];
        assert!(matches!(
            manager.negotiate(id, too_big),
            Err(ChannelError::TooLarge(_))
        ));
    }

    #[test]
    fn sync_send_is_recorded() {
        let mut manager = ChannelManager::new();
        let id = manager.create("a", share(), true).expect("creates");
        assert!(manager.get(id).unwrap().sync_send);
    }
}
