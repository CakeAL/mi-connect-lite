//! Shared initiator state machine for the Lyra `00150323` mesh handshake.
//!
//! Both the blocking CLI clipboard path and the event-driven receiver service
//! drive this state machine. It only advances on parsed announcements and returns
//! protocol bytes for the caller to send; socket ownership stays with the caller.

use mc_identity::account_pair::AccountPairInitiator;
use mc_identity::cloud_cert::IdentityCertBundle;
use mc_identity::logical_crypto::RecordKey;
use mc_proto::announce::{self, AccountPairMessage, Announcement, FileAuthResponse};
use mc_proto::logical::{self, ConnectionRequest};
use mc_transport::link::{Envelope, KIND_ENCRYPTED, KIND_NETWORKING, VERSION};

/// Service name shared by the mesh clipboard and notification topics.
pub(crate) const SERVICE_LYRA_MESH: &str = "00150323";

/// Why the peer rejected the `AccountPair` exchange.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AccountPairRejectStage {
    /// `ServerNotify` carried a non-zero alert status; signed-out fallback is allowed.
    ServerNotify,
    /// `ServerFinished` carried an alert status.
    ServerFinished,
}

/// Result of feeding one announcement into an [`AccountPairFlow`].
pub(crate) enum AccountPairStep {
    /// No matching message yet; the flow is unchanged.
    Pending,
    /// Send this announcement and continue waiting.
    Reply(Vec<u8>),
    /// Same-account authentication completed.
    Authorized {
        /// Record key protecting the logical connection.
        key: Box<RecordKey>,
        /// Peer DID verified from the peer certificate.
        peer_did: String,
    },
    /// The peer returned an alert instead of continuing `AccountPair`.
    Rejected {
        /// Alert code carried by the peer.
        code: u64,
        /// Which `AccountPair` step was rejected.
        stage: AccountPairRejectStage,
    },
}

/// Plain-Lyra `AccountPair` initiator flow shared by mesh, synergy, and service channels.
pub(crate) struct AccountPairFlow {
    tx: u64,
    local_seq: u64,
    peer_seq: u8,
    phase: Option<AccountPairPhase>,
}

enum AccountPairPhase {
    ServerNotify(Box<AccountPairInitiator>),
    ServerFinished(Box<AccountPairInitiator>),
}

impl AccountPairFlow {
    /// Starts `AccountPair` by sending `ClientNotify` as the first reply.
    pub(crate) fn start(
        bundle: &IdentityCertBundle,
        tx: u64,
        local_seq: u64,
        peer_seq: u8,
    ) -> Result<(Self, Vec<u8>), Box<dyn std::error::Error>> {
        let (initiator, km) = AccountPairInitiator::start(bundle)?;
        let notify = announce::build_account_client_notify_with_seq(
            &km.random,
            &km.point,
            tx,
            local_seq,
            u64::from(peer_seq),
        );
        let flow = Self {
            tx,
            local_seq,
            peer_seq,
            phase: Some(AccountPairPhase::ServerNotify(Box::new(initiator))),
        };
        Ok((flow, notify))
    }

    /// Whether the frame belongs to this transaction.
    pub(crate) fn accepts(&self, frame: &Announcement) -> bool {
        frame.sent_at == self.tx
    }

    /// Transaction id shared by every message in this exchange.
    pub(crate) fn tx(&self) -> u64 {
        self.tx
    }

    /// Local logical connection sequence.
    pub(crate) fn local_seq(&self) -> u64 {
        self.local_seq
    }

    /// Peer logical connection sequence.
    pub(crate) fn peer_seq(&self) -> u8 {
        self.peer_seq
    }

    /// Advances the exchange with one announcement.
    pub(crate) fn advance(
        &mut self,
        frame: &Announcement,
    ) -> Result<AccountPairStep, Box<dyn std::error::Error>> {
        if !self.accepts(frame) {
            return Ok(AccountPairStep::Pending);
        }
        let Some(phase) = self.phase.take() else {
            return Ok(AccountPairStep::Pending);
        };
        match phase {
            AccountPairPhase::ServerNotify(mut initiator) => {
                if let Some(AccountPairMessage::ServerNotify {
                    key,
                    encrypted_cred,
                }) = &frame.account_pair
                {
                    let encrypted_cred = initiator.handle_server_notify(key, encrypted_cred)?;
                    let finished = announce::build_account_client_finished_with_seq(
                        &encrypted_cred,
                        self.tx,
                        self.local_seq,
                        u64::from(self.peer_seq),
                    );
                    self.phase = Some(AccountPairPhase::ServerFinished(initiator));
                    Ok(AccountPairStep::Reply(finished))
                } else if let Some(FileAuthResponse::Status(code)) = frame.file_auth_response {
                    Ok(AccountPairStep::Rejected {
                        code,
                        stage: AccountPairRejectStage::ServerNotify,
                    })
                } else {
                    self.phase = Some(AccountPairPhase::ServerNotify(initiator));
                    Ok(AccountPairStep::Pending)
                }
            }
            AccountPairPhase::ServerFinished(initiator) => {
                if let Some(AccountPairMessage::ServerFinished { session_proof, .. }) =
                    &frame.account_pair
                {
                    let (key, peer_did) = initiator.finish(session_proof)?;
                    Ok(AccountPairStep::Authorized {
                        key: Box::new(key),
                        peer_did,
                    })
                } else if let Some(FileAuthResponse::Status(code)) = frame.file_auth_response {
                    Ok(AccountPairStep::Rejected {
                        code,
                        stage: AccountPairRejectStage::ServerFinished,
                    })
                } else {
                    self.phase = Some(AccountPairPhase::ServerFinished(initiator));
                    Ok(AccountPairStep::Pending)
                }
            }
        }
    }
}

/// Result of feeding one announcement into a [`MeshInitiator`].
pub(crate) enum MeshInitiatorStep {
    /// No matching message yet; the state machine is unchanged.
    Pending,
    /// Send this announcement and continue waiting.
    Reply(Vec<u8>),
    /// The peer accepted the logical connection; send the ACK and `SyncFrame` next.
    Connected {
        /// Record key protecting the mesh `MessageCenter`.
        key: Box<RecordKey>,
        /// Peer's sequence for this logical connection.
        peer_seq: u8,
        /// Transaction identifier for the handshake.
        tx: u64,
        /// Local sequence for this logical connection.
        local_seq: u64,
    },
    /// `AccountPair` authentication was rejected.
    Rejected {
        /// Alert code carried by the peer.
        code: u64,
        /// Which `AccountPair` step was rejected.
        stage: AccountPairRejectStage,
    },
}

/// One same-account `00150323` mesh initiator, independent of its transport loop.
pub(crate) struct MeshInitiator {
    tx: u64,
    local_seq: u64,
    stage: Option<MeshStage>,
}

enum MeshStage {
    OfferAck,
    AccountPair(AccountPairFlow),
    LogiResp { peer_seq: u8, key: Box<RecordKey> },
}

impl MeshInitiator {
    /// Builds the initial service offer and the state waiting for its acknowledgement.
    pub(crate) fn start(bundle: &IdentityCertBundle, tx: u64, local_seq: u64) -> (Self, Vec<u8>) {
        let uid_feature = mc_identity::account_pair::build_uid_feature(&bundle.user_id);
        let offer = announce::build_service_offer_with_seq(
            SERVICE_LYRA_MESH,
            announce::TRUST_LEVEL_SAME_ACCOUNT,
            Some(&uid_feature),
            tx,
            local_seq,
        );
        let initiator = Self {
            tx,
            local_seq,
            stage: Some(MeshStage::OfferAck),
        };
        (initiator, offer)
    }

    /// Transaction id shared by every message in this mesh handshake.
    pub(crate) fn tx(&self) -> u64 {
        self.tx
    }

    /// Local logical connection sequence for this mesh handshake.
    pub(crate) fn local_seq(&self) -> u64 {
        self.local_seq
    }

    /// Whether this state machine recognizes the frame as part of its exchange.
    pub(crate) fn accepts(&self, frame: &Announcement) -> bool {
        match self.stage.as_ref() {
            Some(MeshStage::OfferAck) => frame.sent_at == self.tx && frame.category == 5,
            Some(MeshStage::AccountPair(flow)) => flow.accepts(frame),
            Some(MeshStage::LogiResp { .. }) => frame.sent_at == self.tx,
            None => false,
        }
    }

    /// Advances the handshake with one announcement.
    pub(crate) fn advance(
        &mut self,
        frame: &Announcement,
        identity_bundle: Option<&IdentityCertBundle>,
    ) -> Result<MeshInitiatorStep, Box<dyn std::error::Error>> {
        if !self.accepts(frame) {
            return Ok(MeshInitiatorStep::Pending);
        }
        let Some(stage) = self.stage.take() else {
            return Ok(MeshInitiatorStep::Pending);
        };
        match stage {
            MeshStage::OfferAck => {
                let Some(bundle) = identity_bundle else {
                    self.stage = Some(MeshStage::OfferAck);
                    return Ok(MeshInitiatorStep::Pending);
                };
                let peer_seq = u8::try_from(frame.sequence).unwrap_or(1);
                let (flow, notify) =
                    AccountPairFlow::start(bundle, self.tx, self.local_seq, peer_seq)?;
                self.stage = Some(MeshStage::AccountPair(flow));
                Ok(MeshInitiatorStep::Reply(notify))
            }
            MeshStage::AccountPair(mut flow) => match flow.advance(frame)? {
                AccountPairStep::Pending => {
                    self.stage = Some(MeshStage::AccountPair(flow));
                    Ok(MeshInitiatorStep::Pending)
                }
                AccountPairStep::Reply(bytes) => {
                    self.stage = Some(MeshStage::AccountPair(flow));
                    Ok(MeshInitiatorStep::Reply(bytes))
                }
                AccountPairStep::Authorized { key, .. } => {
                    let logi_req = ConnectionRequest {
                        service: SERVICE_LYRA_MESH.to_owned(),
                        private_data: Vec::new(),
                    }
                    .encode_with_confirm(false);
                    let wrapped = announce::wrap_protected_with_seq(
                        self.tx,
                        &key.seal(&logi_req)?,
                        self.local_seq,
                        u64::from(flow.peer_seq),
                    );
                    self.stage = Some(MeshStage::LogiResp {
                        peer_seq: flow.peer_seq,
                        key,
                    });
                    Ok(MeshInitiatorStep::Reply(wrapped))
                }
                AccountPairStep::Rejected { code, stage } => {
                    Ok(MeshInitiatorStep::Rejected { code, stage })
                }
            },
            MeshStage::LogiResp { peer_seq, key } => {
                if let Some(body) = frame.protected_body.as_deref()
                    && let Ok(plain) = key.open(body)
                    && let Ok((status, _)) = logical::connection_response_status(&plain)
                {
                    if status != 0 {
                        return Err(format!(
                            "peer rejected 00150323 mesh connection (status {status})"
                        )
                        .into());
                    }
                    Ok(MeshInitiatorStep::Connected {
                        key,
                        peer_seq,
                        tx: self.tx,
                        local_seq: self.local_seq,
                    })
                } else {
                    self.stage = Some(MeshStage::LogiResp { peer_seq, key });
                    Ok(MeshInitiatorStep::Pending)
                }
            }
        }
    }
}

/// Wraps the protected acknowledgement for an accepted mesh logical connection.
pub(crate) fn connection_ack(
    tx: u64,
    local_seq: u64,
    peer_seq: u8,
    key: &RecordKey,
) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    Ok(announce::wrap_protected_with_seq(
        tx,
        &key.seal(&logical::response_ack(0))?,
        local_seq,
        u64::from(peer_seq),
    ))
}

/// Wait for an authenticated SDK response before a single Networking registration.
pub(crate) const MESH_PROBE_DELAY: std::time::Duration = std::time::Duration::from_secs(1);

/// Framing of one authenticated `00150323` logical connection.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MeshWire {
    /// SDK data, with an explicit encryption flag after the slot.
    #[default]
    Sdk41,
    /// Networking data, with the protected record immediately after the slot.
    Networking33,
}

impl MeshWire {
    /// Initial Mesh envelope before a peer has replied.
    pub(crate) const fn initial() -> Self {
        Self::Sdk41
    }

    /// Wrap the module byte and its payload in one authenticated record.
    pub(crate) fn packet(
        self,
        peer_seq: u8,
        key: &RecordKey,
        plain: &[u8],
    ) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
        let (kind, mut body) = match self {
            Self::Sdk41 => (KIND_ENCRYPTED, vec![peer_seq, 1]),
            Self::Networking33 => (KIND_NETWORKING, vec![peer_seq]),
        };
        body.extend_from_slice(&key.seal(plain)?);
        Ok(Envelope::new(kind, body).to_vec())
    }

    /// Select a format only after the Mesh key authenticates this exact record.
    /// An unencrypted SDK control message cannot establish a Mesh format.
    pub(crate) fn decode(key: &RecordKey, bytes: &[u8]) -> Option<(Self, Vec<u8>)> {
        let (env, used) = Envelope::parse(bytes).ok()?;
        if used != bytes.len() || env.version != VERSION {
            return None;
        }
        let (wire, record) = match (env.kind, env.body.as_slice()) {
            (KIND_ENCRYPTED, [_, 1, rest @ ..]) => (Self::Sdk41, rest),
            (KIND_NETWORKING, [_, rest @ ..]) => (Self::Networking33, rest),
            _ => return None,
        };
        let plain = key.open(record).ok()?;
        (!plain.is_empty()).then_some((wire, plain))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mesh_envelopes_preserve_slot_module_and_authentication() {
        let key = RecordKey::new(&[5; 32]);
        let wrong_key = RecordKey::new(&[6; 32]);
        let payload = [0, 8, 1, 42, 0];
        for (wire, kind, offset) in [
            (MeshWire::Sdk41, KIND_ENCRYPTED, 2),
            (MeshWire::Networking33, KIND_NETWORKING, 1),
        ] {
            let mut bytes = wire.packet(17, &key, &payload).unwrap();
            let (envelope, _) = Envelope::parse(&bytes).unwrap();
            assert_eq!(envelope.kind, kind);
            assert_eq!(envelope.body[0], 17);
            if wire == MeshWire::Sdk41 {
                assert_eq!(envelope.body[1], 1);
            }
            assert_eq!(key.open(&envelope.body[offset..]).unwrap(), payload);
            assert_eq!(
                MeshWire::decode(&key, &bytes),
                Some((wire, payload.to_vec()))
            );
            assert!(MeshWire::decode(&wrong_key, &bytes).is_none());
            *bytes.last_mut().unwrap() ^= 1;
            assert!(MeshWire::decode(&key, &bytes).is_none());
        }
        let mut body = vec![17, 0];
        body.extend_from_slice(&payload);
        let clear = Envelope::new(KIND_ENCRYPTED, body).to_vec();
        assert!(MeshWire::decode(&key, &clear).is_none());
    }
}
