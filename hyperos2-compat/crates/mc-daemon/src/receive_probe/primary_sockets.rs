//! Keep the advertised listener when a peer still associates its source port
//! with an earlier KCP session. Only the affected outbound Mesh uses a fresh
//! port, and only while that link exists.

use super::{Endpoint, HelloRole, Link, OfferStage, OutboundMeshStage, ReceiveOptions, send};
use std::collections::HashMap;
use std::io;
use std::net::{SocketAddr, UdpSocket};
use std::time::{Duration, Instant};

const HELLO_RETRY_DELAY: Duration = Duration::from_secs(2);

pub(super) struct PrimarySockets<'a> {
    shared: &'a UdpSocket,
    dedicated: HashMap<SocketAddr, UdpSocket>,
}

impl<'a> PrimarySockets<'a> {
    pub(super) fn new(shared: &'a UdpSocket) -> Self {
        Self {
            shared,
            dedicated: HashMap::new(),
        }
    }

    pub(super) fn for_peer(&self, peer: SocketAddr) -> &UdpSocket {
        self.dedicated.get(&peer).unwrap_or(self.shared)
    }

    pub(super) fn release(&mut self, peer: SocketAddr) {
        self.dedicated.remove(&peer);
    }

    pub(super) fn retain_live(&mut self, links: &HashMap<SocketAddr, Link>) {
        self.dedicated.retain(|addr, _| links.contains_key(addr));
    }

    pub(super) fn retry_deadline(options: &ReceiveOptions<'_>) -> Option<Instant> {
        // Ephemeral CLI probes already get a new port on every attempt.
        (options.port != 0 && options.identity_bundle.is_some())
            .then(|| Instant::now() + HELLO_RETRY_DELAY)
    }

    pub(super) fn retry_hello(
        &mut self,
        link: &mut Link,
        options: &ReceiveOptions<'_>,
        now: u32,
    ) -> Result<bool, Box<dyn std::error::Error>> {
        let Some(OutboundMeshStage::Hello { retry_at }) = &mut link.outbound_mesh else {
            return Ok(false);
        };
        if !retry_at.is_some_and(|due| Instant::now() >= due) {
            return Ok(false);
        }
        *retry_at = None;
        let Some(bundle) = &options.identity_bundle else {
            return Ok(false);
        };
        // Never reset an established connection, a file offer, or a
        // partially authenticated session. A rejected handshake is final.
        if !link.channel_sockets.is_empty()
            || !matches!(link.offer, OfferStage::Idle)
            || link.outbound_synergy.is_some()
            || link.mesh.is_some()
            || !link.peer_did.is_empty()
            || self.dedicated.contains_key(&link.remote)
        {
            return Ok(false);
        }
        let socket = UdpSocket::bind((self.shared.local_addr()?.ip(), 0))?;
        socket.set_nonblocking(true)?;
        let hello = HelloRole::Initiator.build_for_bundle(
            options.identity,
            options.name,
            &bundle.uid_hash_hex,
            Some(bundle),
        );
        let mut endpoint = Endpoint::new();
        send(
            &socket,
            link.remote,
            endpoint.send_datagrams(&hello.to_bytes(), now)?,
        )?;
        self.dedicated.insert(link.remote, socket);
        link.endpoint = endpoint;
        Ok(true)
    }

    pub(super) fn read_timeout(&self, idle: Duration) -> Duration {
        if self.dedicated.is_empty() {
            idle
        } else {
            idle.min(Duration::from_millis(80))
        }
    }

    /// Drop late replies to the superseded Hello. A fresh phone-initiated
    /// Hello on the original listener is still handled by the receiver.
    pub(super) fn recv_from(&self, buf: &mut [u8]) -> io::Result<(usize, SocketAddr, bool)> {
        for (peer, socket) in &self.dedicated {
            if let Ok((len, from)) = socket.recv_from(buf)
                && from == *peer
            {
                return Ok((len, from, false));
            }
        }
        let (len, from) = self.shared.recv_from(buf)?;
        Ok((len, from, self.dedicated.contains_key(&from)))
    }
}
