// Keep callbacks inline. HyperOS returned empty extensions for batches of 40.
const NOTIFICATION_BATCH: usize = 10;
const MAX_REACTIVE_UNSUB: usize = 256;

#[derive(Default)]
struct Subscription {
    packages: Vec<String>,
    offset: usize,
    confirmed: usize,
    query_sent: bool,
}

impl Subscription {
    fn current(&self) -> &[String] {
        &self.packages[self.offset..self.packages.len().min(self.offset + NOTIFICATION_BATCH)]
    }

    fn acknowledge(
        &mut self,
        code: i32,
        results: &[AppSubscriptionResult],
    ) -> Option<NotificationSyncState> {
        let batch = self.current();
        if batch.is_empty() {
            return None;
        }
        let state = NotificationSyncState::on_subscribe_callback(code, results);
        let NotificationSyncState::Active { .. } = state else {
            return Some(state);
        };
        // Ignore a delayed reply from a previous batch after a retry.
        if !results.is_empty() && !results.iter().any(|r| batch.contains(&r.package_name)) {
            return None;
        }
        let confirmed = batch
            .iter()
            .filter(|name| {
                results.iter().any(|r| {
                    r.package_name == **name
                        && r.result_code == mc_core::notification::APP_RESULT_SUCCESS
                })
            })
            .count();
        self.offset += batch.len();
        self.confirmed += confirmed;
        Some(if self.offset == self.packages.len() {
            NotificationSyncState::Active {
                subscribed_count: self.confirmed,
            }
        } else {
            NotificationSyncState::Subscribing
        })
    }
}

struct PendingMeshSync {
    due: Instant,
    notification_sync: bool,
    emit_synced: bool,
}

struct MeshChannel {
    app_query: Option<Receiver<Vec<String>>>,
    subscription: Subscription,
    notifications_denied: bool,
    reactive_unsub_sent: HashSet<String>,
    account_peer: Option<DidShort>,
    tx: u64,
    local_seq: u64,
    peer_seq: u8,
    mc_seq: u8,
    key: Box<RecordKey>,
    synced: bool,
    pending_sync: Option<PendingMeshSync>,
}

enum OutboundMeshStage {
    Hello,
    Handshake(MeshInitiator),
}

enum OutboundSynergyStage {
    OfferAck {
        tx: u64,
        local_seq: u64,
        session_id: u64,
        paths: Vec<PathBuf>,
        event_tx: std::sync::mpsc::Sender<SynergyEvent>,
    },
    AccountPair {
        flow: crate::mesh_initiator::AccountPairFlow,
        session_id: u64,
        paths: Vec<PathBuf>,
        event_tx: std::sync::mpsc::Sender<SynergyEvent>,
    },
    LogiResp {
        tx: u64,
        local_seq: u64,
        peer_seq: u8,
        session_id: u64,
        paths: Vec<PathBuf>,
        event_tx: std::sync::mpsc::Sender<SynergyEvent>,
        key: Box<RecordKey>,
        transport_key_bytes: [u8; 32],
    },
    PortResp {
        session_id: u64,
        paths: Vec<PathBuf>,
        event_tx: std::sync::mpsc::Sender<SynergyEvent>,
        key: Box<RecordKey>,
        transport_key_bytes: [u8; 32],
    },
}

struct Link {
    endpoint: Endpoint,
    remote: SocketAddr,
    peer_did: String,
    peer_account_hash: String,
    last_seen: Instant,
    keepalive_enabled: bool,
    last_ping: Instant,
    offer: OfferStage,
    outbound_mesh: Option<OutboundMeshStage>,
    outbound_synergy: Option<OutboundSynergyStage>,
    next_local_seq: u64,
    channel_sockets: Vec<ChannelSocket>,
    mesh: Option<MeshChannel>,
    /// Set when an incoming `LOGI_CONN_DISCONNECT` (`category = 4`) clears
    /// this link's `00150323` Mesh. The receiver loop turns it into a single
    /// global disconnect only when no other synced Mesh remains.
    mesh_disconnected: bool,
}

fn disconnect_matches(frame: &Announcement, tx: u64, local_seq: u64, peer_seq: u64) -> bool {
    if frame.sent_at == 0 && frame.sequence == 0 && frame.dest_sequence == 0 {
        return true;
    }
    (tx != 0 && frame.sent_at == tx)
        || (peer_seq != 0 && frame.sequence == peer_seq)
        || (local_seq != 0 && frame.dest_sequence == local_seq)
}

fn has_synced_mesh(links: &HashMap<SocketAddr, Link>) -> bool {
    links
        .values()
        .any(|session| session.mesh.as_ref().is_some_and(|mesh| mesh.synced))
}

fn has_synced_mesh_elsewhere(links: &HashMap<SocketAddr, Link>, remote: SocketAddr) -> bool {
    links.iter().any(|(addr, session)| {
        *addr != remote && session.mesh.as_ref().is_some_and(|mesh| mesh.synced)
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum IncomingFilePolicy {
    Disabled,
    Reject,
    AutoAccept,
    RequireApproval,
}

impl IncomingFilePolicy {
    const fn from_flags(receive_files: bool, auto_accept: bool, require_approval: bool) -> Self {
        if !receive_files {
            Self::Disabled
        } else if !auto_accept {
            Self::Reject
        } else if require_approval {
            Self::RequireApproval
        } else {
            Self::AutoAccept
        }
    }

    const fn accepts_express_handshake(self) -> bool {
        !matches!(self, Self::Disabled)
    }
}

struct ChannelSocket {
    socket: UdpSocket,
    endpoint: Endpoint,
    transport_key: RecordKey,
    remote: Option<SocketAddr>,
    service_kind: ServiceKind,
    logical_tx: u64,
    local_seq: u64,
    peer_seq: u64,
    negotiated: bool,
    pending_handshake_at: Option<Instant>,
    peer_mtu: usize,
    file_policy: IncomingFilePolicy,
    pending_file_offer: Option<PendingFileOffer>,
    inbox_dir: PathBuf,
    reassembler: FragmentReassembler,
    byte_stream: ByteStreamReassembler,
    /// Sequence number shared by every outbound `MiExpress` control reply on
    /// this channel, including `ByteStream`, `StreamRcvBegin` and `StreamRcvEnd`.
    next_control_serial: i32,
    express_server: Option<ExpressDataServer>,
    received_files: Vec<ReceivedFile>,
    completed_tasks: usize,
    /// The accepted `FileSendRequest` manifest. It is an advisory identity map
    /// used to recognize retries, never a whitelist: some phone builds expose
    /// different names or sizes in the manifest and the actual stream.
    transfer_manifest: Option<IncomingTransfer>,
    /// Active stream id -> matching manifest entry, when one was recognized.
    active_transfer_streams: HashMap<i32, Option<usize>>,
    /// Stream ids already published for the current task, including streams
    /// whose manifest metadata could not be matched.
    completed_transfer_streams: HashMap<i32, Option<usize>>,
    trust_session: Option<TrustChannelSession>,
    hardware_inbox: std::collections::VecDeque<Vec<u8>>,
    synergy_incoming: HashMap<i32, SynergyIncomingStream>,
    synergy_events: std::collections::VecDeque<SynergyEvent>,
}

struct PendingFileOffer {
    offer_id: u64,
    peer: SocketAddr,
    request: FileSendRequest,
}

static NEXT_FILE_OFFER_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

struct IncomingTransfer {
    task_id: String,
    files: Vec<FileInfo>,
    saved: Vec<bool>,
}

impl IncomingTransfer {
    fn new(task_id: String, files: Vec<FileInfo>) -> Self {
        let saved = vec![false; files.len()];
        Self {
            task_id,
            files,
            saved,
        }
    }

    /// Finds the best manifest entry a `TlvStreamSnd` belongs to.
    ///
    /// Exact identity is preferred, but metadata differences are common for
    /// document providers (for example a manifest size of zero while the
    /// stream carries the real size). Those are only weaker matching signals,
    /// not reasons to reject a valid transfer.
    fn match_stream(&self, send: &StreamSend) -> Option<usize> {
        let same_size = |file: &FileInfo| {
            send.content_length < 0 || i64::try_from(file.size).ok() == Some(send.content_length)
        };
        let same_id = |file: &FileInfo| !send.extra.is_empty() && file.id == send.extra;
        let same_name = |file: &FileInfo| same_filename(&file.name, &send.filename);
        let choose = |predicate: &dyn Fn(&FileInfo) -> bool| {
            let mut saved = None;
            for (index, file) in self.files.iter().enumerate() {
                if predicate(file) {
                    if !self.saved[index] {
                        return Some(index);
                    }
                    saved.get_or_insert(index);
                }
            }
            saved
        };

        choose(&|file| same_id(file) && same_size(file))
            .or_else(|| choose(&|file| same_name(file) && same_size(file)))
            .or_else(|| choose(&same_id))
            .or_else(|| choose(&same_name))
    }
}

fn same_filename(left: &str, right: &str) -> bool {
    fn basename(raw: &str) -> &str {
        raw.rsplit(['/', '\\'])
            .find(|part| !part.is_empty())
            .unwrap_or(raw)
            .trim()
    }

    let left = basename(left);
    let right = basename(right);
    !left.is_empty() && left.eq_ignore_ascii_case(right)
}

struct InboundContext<'a> {
    socket: &'a UdpSocket,
    now: u32,
    local_name: &'a str,
    offer_mode: OfferMode,
    inbox_dir: &'a Path,
    /// Optional staging directory for `synergy` drag-out streams. The mirror
    /// primary accepts ordinary share files directly in the user's inbox but
    /// keeps synergy files staged until the mirror window publishes them.
    synergy_staging_dir: Option<&'a Path>,
    auto_accept: bool,
    identity_bundle: Option<&'a IdentityCertBundle>,
    trust_state: &'a TrustRuntimeState,
    on_event: Option<&'a dyn Fn(crate::NativeEvent)>,
}

struct NotificationRoute<'a> {
    peer_did: &'a str,
    peer_addr: &'a str,
    identity_bundle: Option<&'a IdentityCertBundle>,
    on_event: Option<&'a dyn Fn(crate::NativeEvent)>,
}

fn handle_phone_notification<P: Pasteboard>(
    mesh: &mut MeshChannel,
    msg: mc_core::notification::PhoneNotification,
    notif_state: &mut NotificationRuntimeState,
    clipboard: Option<&mut ClipboardBridge<P>>,
    pending_notif_payloads: &mut Vec<Vec<u8>>,
    route: &NotificationRoute<'_>,
    account_peer: DidShort,
) {
    let peer_did = account_peer.to_text();
    let identity_ok = !mesh.notifications_denied
        && (msg.sender_device_id.is_empty() || msg.sender_device_id == peer_did)
        && (msg.target_device_id.is_empty()
            || route
                .identity_bundle
                .is_some_and(|id| id.did_short == msg.target_device_id));
    if !identity_ok {
        return;
    }
    if !is_package_allowed(
        &msg.package_name,
        &mesh.subscription.packages,
        &notif_state.config,
    ) {
        let pkg = msg.package_name.trim();
        println!(
            "<= notifi_trans dropped unlisted package (has_package={})",
            !pkg.is_empty()
        );
        if (!mesh.subscription.packages.is_empty() || !notif_state.config.include_recent_apps)
            && is_valid_package_name(pkg)
            && mesh.reactive_unsub_sent.len() < MAX_REACTIVE_UNSUB
            && mesh.reactive_unsub_sent.insert(pkg.to_owned())
        {
            pending_notif_payloads.push(encode_unsubscribe_request(&[pkg.to_owned()]));
            println!(
                "-> mesh 00150323 queued reactive notifi_trans un_sub on {}",
                route.peer_did
            );
        }
        return;
    }
    if notif_state.dedup.accept(&msg, crate::now_millis()) {
        let verify_code = notif_state
            .config
            .auto_copy_verify_code
            .then(|| msg.extract_verify_code())
            .flatten();
        if let Some(code) = verify_code.as_deref()
            && let Some(bridge) = clipboard
        {
            let _ = bridge.apply_local_text_without_echo(code);
        }
        let Some(cb) = route.on_event else {
            println!(
                "<= phone notification received (content hidden, has_verify_code={})",
                verify_code.is_some()
            );
            return;
        };
        println!(
            "<= notifi_trans accepted (has_package={}, has_verify_code={})",
            !msg.package_name.is_empty(),
            verify_code.is_some()
        );
        let app_name = notif_state.config.display_name_for(&msg.package_name);
        cb(crate::NativeEvent::PhoneNotificationReceived {
            peer_did,
            peer_addr: route.peer_addr.to_owned(),
            device_name: msg.device_name,
            package_name: msg.package_name,
            app_name,
            notification_id: msg.notification_id,
            notification_key: msg.notification_key,
            category: msg.category,
            title: msg.title,
            content: msg.content,
            timestamp: msg.timestamp,
            verify_code,
        });
    }
}

fn handle_notification_query(
    mesh: &mut MeshChannel,
    code: i32,
    packages: &[String],
    notif_state: &NotificationRuntimeState,
    pending_notif_payloads: &mut Vec<Vec<u8>>,
    peer_did: &str,
) {
    println!(
        "<= notifi_trans query_callback from {peer_did}: code={code} ({} apps)",
        packages.len()
    );
    if code == CODE_SUCCESS {
        let desired = if mesh.subscription.packages.is_empty() {
            notif_state.config.enabled_packages()
        } else {
            mesh.subscription.packages.clone()
        };
        let stale = stale_subscribed_packages(packages, &desired);
        if !stale.is_empty() {
            println!(
                "-> mesh 00150323 unsubscribing {} stale notification app(s) on {peer_did}",
                stale.len()
            );
            for batch in stale.chunks(NOTIFICATION_BATCH) {
                pending_notif_payloads.push(encode_unsubscribe_request(batch));
            }
        }
    }
}


enum OfferStage {
    Idle,
    WaitingStatus {
        transaction: u64,
        local_seq: u64,
        peer_seq: u8,
        service: ServiceKind,
    },
    WaitingAccountFinished {
        transaction: u64,
        local_seq: u64,
        peer_seq: u8,
        service: ServiceKind,
        responder: Box<AccountPairResponder>,
    },
    WaitingKey {
        transaction: u64,
        local_seq: u64,
        peer_seq: u8,
        service: ServiceKind,
    },
    Protected {
        account_peer: Option<DidShort>,
        transaction: u64,
        local_seq: u64,
        peer_seq: u8,
        service: ServiceKind,
        key: Box<RecordKey>,
        response_sent: bool,
        port_request: Option<PortRequest>,
    },
}

impl Link {
    fn alloc_local_seq(&mut self) -> u64 {
        let seq = self.next_local_seq.max(1);
        self.next_local_seq = if seq >= 254 { 1 } else { seq + 1 };
        seq
    }
    fn send_notification_topic(
        &mut self,
        socket: &UdpSocket,
        now: u32,
        source: DidShort,
        extend: &[u8],
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some(mesh) = &mut self.mesh else {
            return Ok(());
        };
        if !mesh.synced {
            return Ok(());
        }
        let target = mesh.account_peer.ok_or("missing account peer")?;
        let payload = mc_proto::message_center::encode_addressed_topic(
            TOPIC_NOTIFI_TRANS,
            mesh.mc_seq,
            &[0],
            extend,
            Some((source, target)),
        );
        mesh.mc_seq = mesh.mc_seq.wrapping_add(1) & 0x0f;
        let mut body = vec![mesh.peer_seq, 1];
        body.extend_from_slice(&mesh.key.seal(&payload)?);
        let packet = Envelope::new(KIND_ENCRYPTED, body).to_vec();
        send(
            socket,
            self.remote,
            self.endpoint.send_datagrams(&packet, now)?,
        )?;
        Ok(())
    }

    fn send_mesh_offline_notify(
        &mut self,
        socket: &UdpSocket,
        now: u32,
        local_name: &str,
        bundle: &IdentityCertBundle,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some(mesh) = &mut self.mesh else {
            return Ok(());
        };
        let offline = super::native_send::build_mesh_offline_notify_frame(local_name, bundle);
        let mut off_body = vec![mesh.peer_seq, 1];
        off_body.extend_from_slice(&mesh.key.seal(&offline)?);
        let off_packet = Envelope::new(KIND_ENCRYPTED, off_body).to_vec();
        send(
            socket,
            self.remote,
            self.endpoint.send_datagrams(&off_packet, now)?,
        )?;
        Ok(())
    }

    fn send_mesh_sync_update(
        &mut self,
        socket: &UdpSocket,
        now: u32,
        local_name: &str,
        bundle: &IdentityCertBundle,
        notification_sync: bool,
    ) -> Result<(), Box<dyn std::error::Error>> {
        self.send_mesh_offline_notify(socket, now, local_name, bundle)?;
        if let Some(mesh) = &mut self.mesh {
            // Give HyperOS DevRepo ~80 ms to process DEVICE_OFFLINE before the
            // new SyncFrame arrives; a back-to-back pair can be ignored.
            mesh.pending_sync = Some(PendingMeshSync {
                due: Instant::now() + MESH_OFFLINE_SYNC_DELAY,
                notification_sync,
                emit_synced: false,
            });
        }
        Ok(())
    }

    fn flush_pending_mesh_sync(
        &mut self,
        socket: &UdpSocket,
        now: u32,
        local_name: &str,
        identity_bundle: Option<&IdentityCertBundle>,
        notif_state: &mut NotificationRuntimeState,
        on_event: Option<&dyn Fn(crate::NativeEvent)>,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let due_sync = self
            .mesh
            .as_ref()
            .and_then(|mesh| mesh.pending_sync.as_ref())
            .is_some_and(|pending| Instant::now() >= pending.due);
        if !due_sync {
            return Ok(());
        }
        let Some(mesh) = self.mesh.as_mut() else {
            return Ok(());
        };
        let Some(pending) = mesh.pending_sync.take() else {
            return Ok(());
        };
        if let Some(bundle) = identity_bundle {
            let sync = super::native_send::build_mesh_sync_frame_with_options(
                local_name,
                bundle,
                pending.notification_sync,
            );
            let packet = crate::mesh_initiator::sync_frame_packet(mesh.peer_seq, &mesh.key, &sync)?;
            send(
                socket,
                self.remote,
                self.endpoint.send_datagrams(&packet, now)?,
            )?;
            println!(
                "-> mesh 00150323 sent SyncFrame to peer_seq={} (notification_sync={}, {} bytes plaintext)",
                mesh.peer_seq,
                pending.notification_sync,
                sync.len()
            );
        }
        if pending.emit_synced {
            mesh.synced = true;
            if let Some(cb) = on_event {
                cb(crate::NativeEvent::MeshSynced {
                    peer_did: self.peer_did.clone(),
                });
            }
            if notif_state.enabled {
                notif_state.schedule_subscribe(NOTIFY_INITIAL_SUBSCRIBE_DELAY);
            }
        }
        Ok(())
    }

    fn broadcast_clip_packet(
        &mut self,
        socket: &UdpSocket,
        now: u32,
        pkt: &ClipPacket,
        on_event: Option<&dyn Fn(crate::NativeEvent)>,
    ) {
        let preview = clipboard_packet_preview(pkt);
        if let Some(mesh) = &mut self.mesh
            && mesh.synced
            && let Ok(msg) = BroadcastMessage::decode(&pkt.base, &pkt.extend)
        {
            // Match the phone's UniClip wire shape: the MessageCenter topic
            // item sequence is the same 7-bit sequence already encoded in
            // `base[0] >> 1`, not the unrelated notification mesh counter.
            let payload = encode_message_center_clipboard(msg.version & 0x0f, &msg);
            let mut body = vec![mesh.peer_seq, 1];
            match mesh.key.seal(&payload) {
                Ok(sealed) => {
                    body.extend_from_slice(&sealed);
                    let packet = Envelope::new(KIND_ENCRYPTED, body).to_vec();
                    match self.endpoint.send_datagrams(&packet, now) {
                        Ok(dgrams) => match send(socket, self.remote, dgrams) {
                            Ok(()) => {
                                if let Some(cb) = on_event {
                                    cb(crate::NativeEvent::ClipboardSent {
                                        sequence: pkt.sequence,
                                        channel: "mesh".to_owned(),
                                        preview: preview.clone(),
                                    });
                                }
                            }
                            Err(error) => {
                                emit_diagnostic(
                                    on_event,
                                    format!("-> failed to push mesh clipboard update: {error}"),
                                );
                            }
                        },
                        Err(error) => {
                            emit_diagnostic(
                                on_event,
                                format!("-> failed to segment mesh clipboard update: {error}"),
                            );
                        }
                    }
                }
                Err(error) => {
                    emit_diagnostic(
                        on_event,
                        format!("-> failed to seal mesh clipboard update: {error}"),
                    );
                }
            }
        }
        for ch in &mut self.channel_sockets {
            if ch.service_kind == ServiceKind::Clipboard
                && ch.negotiated
                && let Some(peer) = ch.remote
            {
                match ch.send_clip_packet(peer, now, pkt) {
                    Ok(()) => {
                        if let Some(cb) = on_event {
                            cb(crate::NativeEvent::ClipboardSent {
                                sequence: pkt.sequence,
                                channel: "channel".to_owned(),
                                preview: preview.clone(),
                            });
                        }
                    }
                    Err(error) => {
                        emit_diagnostic(
                            on_event,
                            format!("-> failed to push local clipboard update: {error}"),
                        );
                    }
                }
            }
        }
    }

    fn advance_outbound_mesh(
        &mut self,
        ctx: &InboundContext<'_>,
        frame: &Announcement,
        notif_state: &mut NotificationRuntimeState,
    ) -> Result<bool, Box<dyn std::error::Error>> {
        let InboundContext {
            socket,
            now,
            identity_bundle,
            ..
        } = *ctx;
        let accepted = self.outbound_mesh.as_ref().is_some_and(
            |stage| matches!(stage, OutboundMeshStage::Handshake(h) if h.accepts(frame)),
        );
        if !accepted {
            return Ok(false);
        }
        let step = match self.outbound_mesh.as_mut() {
            Some(OutboundMeshStage::Handshake(handshake)) => {
                handshake.advance(frame, identity_bundle)?
            }
            _ => return Ok(false),
        };
        match step {
            MeshInitiatorStep::Pending => {}
            MeshInitiatorStep::Reply(bytes) => {
                send(
                    socket,
                    self.remote,
                    self.endpoint.send_datagrams(&bytes, now)?,
                )?;
            }
            MeshInitiatorStep::Rejected { code, stage } => {
                let error = match stage {
                    AccountPairRejectStage::ServerNotify => {
                        format!("peer rejected 00150323 account pair status {code}")
                    }
                    AccountPairRejectStage::ServerFinished => {
                        format!("peer rejected ClientFinished with alert status {code}")
                    }
                };
                return Err(error.into());
            }
            MeshInitiatorStep::Connected {
                key,
                peer_seq,
                tx,
                local_seq,
            } => {
                self.finish_outbound_mesh_connected(
                    ctx,
                    (tx, local_seq, peer_seq),
                    key,
                    notif_state,
                )?;
            }
        }
        Ok(true)
    }

    fn finish_outbound_mesh_connected(
        &mut self,
        ctx: &InboundContext<'_>,
        ids: (u64, u64, u8),
        key: Box<RecordKey>,
        notif_state: &mut NotificationRuntimeState,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let InboundContext {
            socket,
            now,
            local_name,
            identity_bundle,
            on_event,
            ..
        } = *ctx;
        let (tx, local_seq, peer_seq) = ids;
        let ack = crate::mesh_initiator::connection_ack(tx, local_seq, peer_seq, &key)?;
        send(
            socket,
            self.remote,
            self.endpoint.send_datagrams(&ack, now)?,
        )?;
        let mut pending_sync = None;
        let mut synced = true;
        if let Some(bundle) = identity_bundle {
            if super::native_send::device_type_reset_needed() {
                // Clear a stale cached type (TYPE_PAD or older OtherPc)
                // and give HyperOS DevRepo ~80 ms to commit the offline
                // transition before SyncFrame arrives; a back-to-back
                // pair can be ignored, leaving the peer thinking this
                // computer is offline.
                let offline =
                    super::native_send::build_mesh_offline_notify_frame(local_name, bundle);
                let packet = crate::mesh_initiator::sync_frame_packet(peer_seq, &key, &offline)?;
                send(
                    socket,
                    self.remote,
                    self.endpoint.send_datagrams(&packet, now)?,
                )?;
                synced = false;
                pending_sync = Some(PendingMeshSync {
                    due: Instant::now() + MESH_OFFLINE_SYNC_DELAY,
                    notification_sync: notif_state.enabled,
                    emit_synced: true,
                });
            } else {
                let sync = super::native_send::build_mesh_sync_frame_with_options(
                    local_name,
                    bundle,
                    notif_state.enabled,
                );
                let packet = crate::mesh_initiator::sync_frame_packet(peer_seq, &key, &sync)?;
                send(
                    socket,
                    self.remote,
                    self.endpoint.send_datagrams(&packet, now)?,
                )?;
                println!(
                    "-> mesh 00150323 sent SyncFrame to peer_seq={peer_seq} (notification_sync={}, {} bytes plaintext)",
                    notif_state.enabled,
                    sync.len()
                );
            }
        }
        self.mesh = Some(MeshChannel {
            app_query: None,
            subscription: Subscription::default(),
            notifications_denied: false,
            reactive_unsub_sent: HashSet::new(),
            tx,
            local_seq,
            peer_seq,
            mc_seq: 1,
            key,
            account_peer: DidShort::parse(&self.peer_did).ok(),
            synced,
            pending_sync,
        });
        self.outbound_mesh = None;
        if synced {
            if let Some(cb) = on_event {
                cb(crate::NativeEvent::MeshSynced {
                    peer_did: self.peer_did.clone(),
                });
            }
            if notif_state.enabled {
                notif_state.schedule_subscribe(NOTIFY_INITIAL_SUBSCRIBE_DELAY);
            }
        }
        Ok(())
    }

    #[allow(clippy::too_many_lines)]
    fn advance_outbound_synergy(
        &mut self,
        socket: &UdpSocket,
        now: u32,
        frame: &Announcement,
        identity_bundle: Option<&IdentityCertBundle>,
    ) -> Result<bool, Box<dyn std::error::Error>> {
        let current_tx = match &self.outbound_synergy {
            Some(
                OutboundSynergyStage::OfferAck { tx, .. }
                | OutboundSynergyStage::LogiResp { tx, .. },
            ) => *tx,
            Some(OutboundSynergyStage::AccountPair { flow, .. }) => flow.tx(),
            _ => return Ok(false),
        };
        if frame.sent_at != current_tx {
            return Ok(false);
        }
        if matches!(
            self.outbound_synergy,
            Some(OutboundSynergyStage::OfferAck { .. })
        ) && frame.category != 5
        {
            return Ok(false);
        }
        let stage = self.outbound_synergy.take().expect("checked Some above");
        let fail = |session_id: u64,
                    paths: &[PathBuf],
                    event_tx: &std::sync::mpsc::Sender<SynergyEvent>,
                    err: String| {
            let filename = paths
                .first()
                .and_then(|p| p.file_name())
                .and_then(|n| n.to_str())
                .unwrap_or("file")
                .to_owned();
            eprintln!("-> synergy primary-link upload failed (session={session_id}): {err}");
            let _ = event_tx.send(SynergyEvent::SendFailed {
                session_id,
                filename,
                error: err,
            });
        };
        match stage {
            OutboundSynergyStage::OfferAck {
                tx,
                local_seq,
                session_id,
                paths,
                event_tx,
            } => {
                let Some(bundle) = identity_bundle else {
                    fail(session_id, &paths, &event_tx, "缺少同账号凭据".to_owned());
                    return Ok(true);
                };
                let peer_seq = u8::try_from(frame.sequence).unwrap_or(1);
                let (flow, notify) = AccountPairFlow::start(bundle, tx, local_seq, peer_seq)?;
                send(
                    socket,
                    self.remote,
                    self.endpoint.send_datagrams(&notify, now)?,
                )?;
                println!(
                    "-> synergy account pair client notify (session={session_id}, local_seq={local_seq}, peer_seq={peer_seq}, uid_hash {})",
                    bundle.uid_hash_hex
                );
                self.outbound_synergy = Some(OutboundSynergyStage::AccountPair {
                    flow,
                    session_id,
                    paths,
                    event_tx,
                });
            }
            OutboundSynergyStage::AccountPair {
                mut flow,
                session_id,
                paths,
                event_tx,
            } => match flow.advance(frame)? {
                AccountPairStep::Pending => {
                    self.outbound_synergy = Some(OutboundSynergyStage::AccountPair {
                        flow,
                        session_id,
                        paths,
                        event_tx,
                    });
                }
                AccountPairStep::Reply(bytes) => {
                    send(
                        socket,
                        self.remote,
                        self.endpoint.send_datagrams(&bytes, now)?,
                    )?;
                    println!("-> synergy account pair client finished (session={session_id})");
                    self.outbound_synergy = Some(OutboundSynergyStage::AccountPair {
                        flow,
                        session_id,
                        paths,
                        event_tx,
                    });
                }
                AccountPairStep::Authorized { key, peer_did } => {
                    let tx = flow.tx();
                    let local_seq = flow.local_seq();
                    let peer_seq = flow.peer_seq();
                    println!(
                        "<- synergy mutual auth succeeded (session={session_id}, peer did {peer_did})"
                    );
                    let mut transport_key_bytes = [0_u8; 32];
                    let mut channel_random = [0_u8; 32];
                    super::native_send::fill_random(&mut transport_key_bytes)?;
                    super::native_send::fill_random(&mut channel_random)?;
                    let port_request = PortRequest {
                        peer_channel: u32::try_from(local_seq).unwrap_or(2),
                        transport_key: transport_key_bytes,
                        initiator_random: channel_random.to_vec(),
                    };
                    let logi_req = ConnectionRequest {
                        service: mc_mirror::wire::SERVICE_MIRROR_SYNERGY.to_owned(),
                        private_data: port_request.to_user_info_with_system_data(
                            0,
                            USER_INFO_PLATFORM_MACOS,
                            super::native_send::USER_INFO_APP_ID,
                            &USER_INFO_SYSTEM_DATA,
                        ),
                    }
                    .encode();
                    let wrapped = announce::wrap_protected_with_seq(
                        tx,
                        &key.seal(&logi_req)?,
                        local_seq,
                        u64::from(peer_seq),
                    );
                    send(
                        socket,
                        self.remote,
                        self.endpoint.send_datagrams(&wrapped, now)?,
                    )?;
                    self.outbound_synergy = Some(OutboundSynergyStage::LogiResp {
                        tx,
                        local_seq,
                        peer_seq,
                        session_id,
                        paths,
                        event_tx,
                        key,
                        transport_key_bytes,
                    });
                }
                AccountPairStep::Rejected { code, stage } => {
                    let message = match stage {
                        AccountPairRejectStage::ServerNotify => {
                            format!("协同通道账号互认被拒 (status {code})")
                        }
                        AccountPairRejectStage::ServerFinished => {
                            format!("协同通道互认完成阶段被拒 (status {code})")
                        }
                    };
                    fail(session_id, &paths, &event_tx, message);
                }
            },
            OutboundSynergyStage::LogiResp {
                tx,
                local_seq,
                peer_seq,
                session_id,
                paths,
                event_tx,
                key,
                transport_key_bytes,
            } => {
                if let Some(body) = frame.protected_body.as_deref()
                    && let Ok(plain) = key.open(body)
                    && let Ok((status, _)) = logical::connection_response_status(&plain)
                {
                    if status != 0 {
                        fail(
                            session_id,
                            &paths,
                            &event_tx,
                            format!("手机拒绝协同通道连接 (status {status})"),
                        );
                        return Ok(true);
                    }
                    let ack = crate::mesh_initiator::connection_ack(tx, local_seq, peer_seq, &key)?;
                    send(
                        socket,
                        self.remote,
                        self.endpoint.send_datagrams(&ack, now)?,
                    )?;
                    println!(
                        "<- synergy logical response accepted on primary link (session={session_id}); awaiting PortResponse"
                    );
                    self.outbound_synergy = Some(OutboundSynergyStage::PortResp {
                        session_id,
                        paths,
                        event_tx,
                        key,
                        transport_key_bytes,
                    });
                } else {
                    self.outbound_synergy = Some(OutboundSynergyStage::LogiResp {
                        tx,
                        local_seq,
                        peer_seq,
                        session_id,
                        paths,
                        event_tx,
                        key,
                        transport_key_bytes,
                    });
                }
            }
            other @ OutboundSynergyStage::PortResp { .. } => {
                self.outbound_synergy = Some(other);
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn try_handle_outbound_synergy_port_response(&mut self, message_bytes: &[u8]) -> bool {
        let Some(OutboundSynergyStage::PortResp { key, .. }) = &self.outbound_synergy else {
            return false;
        };
        let Ok((env, _)) = Envelope::parse(message_bytes) else {
            return false;
        };
        let Ok(payload) = super::native_send::decode_kind41_payload(key, &env.body) else {
            return false;
        };
        let Ok(port_response) = mc_proto::channel::PortResponse::decode(&payload) else {
            return false;
        };
        let Some(OutboundSynergyStage::PortResp {
            session_id,
            paths,
            event_tx,
            transport_key_bytes,
            ..
        }) = self.outbound_synergy.take()
        else {
            return false;
        };
        let peer_ip = self.remote.ip();
        println!(
            "<- synergy negotiated channel {} on UDP {} (session={session_id}); starting Express upload",
            port_response.local_channel, port_response.local_port
        );
        let _ = std::thread::Builder::new()
            .name(format!("mcl-synergy-data-{session_id}"))
            .spawn(move || {
                super::native_send::stream_synergy_files_on_channel(
                    peer_ip,
                    port_response.local_port,
                    port_response.local_channel,
                    transport_key_bytes,
                    session_id,
                    &paths,
                    |ev| {
                        let _ = event_tx.send(ev);
                    },
                );
            });
        true
    }

    fn handle_message<P: Pasteboard>(
        &mut self,
        message: &Message,
        ctx: &InboundContext<'_>,
        notif_state: &mut NotificationRuntimeState,
        clipboard: Option<&mut ClipboardBridge<P>>,
    ) -> Result<bool, Box<dyn std::error::Error>> {
        let InboundContext { socket, now, .. } = *ctx;
        if matches!(self.outbound_mesh, Some(OutboundMeshStage::Hello))
            && let Ok(peer_hello) = Hello::parse(&message.bytes)
            && peer_hello.role == 2
            && peer_hello.body_field == 4
        {
            return self.handle_outbound_hello(ctx, &peer_hello);
        }
        if let Some(keepalive) = message.keepalive_body() {
            if let Some(counter) = keepalive_request_counter(&keepalive) {
                let own = self.endpoint.take_counter();
                let reply = Endpoint::keepalive_envelope(&Endpoint::build_pong_v5(own, counter));
                send(
                    socket,
                    self.remote,
                    self.endpoint.send_datagrams(&reply, now)?,
                )?;
            }
        } else if message.kind == Some(announce::KIND) {
            self.handle_announcement(message, ctx, notif_state)?;
            return Ok(true);
        } else if message.kind == Some(KIND_ENCRYPTED) {
            return self.handle_encrypted_message(message, ctx, notif_state, clipboard);
        } else {
            println!(
                "<- link message kind={:?}, {} bytes",
                message.kind,
                message.bytes.len()
            );
        }
        Ok(false)
    }

    fn handle_encrypted_message<P: Pasteboard>(
        &mut self,
        message: &Message,
        ctx: &InboundContext<'_>,
        notif_state: &mut NotificationRuntimeState,
        clipboard: Option<&mut ClipboardBridge<P>>,
    ) -> Result<bool, Box<dyn std::error::Error>> {
        if self.try_handle_outbound_synergy_port_response(&message.bytes) {
            return Ok(true);
        }
        let decoded = self.mesh.as_ref().and_then(|mesh| {
            let (env, _) = Envelope::parse(&message.bytes).ok()?;
            super::native_send::decode_kind41_payload(&mesh.key, &env.body).ok()
        });
        let Some(plain) = decoded else {
            let message = format!(
                "<- kind 41 encrypted control decode failed ({} bytes)",
                message.bytes.len()
            );
            println!("{message}");
            emit_diagnostic(ctx.on_event, message);
            return Ok(false);
        };
        let module_id = plain.first().copied().unwrap_or(0xff);
        if module_id == MODULE_ID_MESSAGE_CENTER {
            match decode_topics(&plain) {
                Ok(items) => {
                    self.handle_message_center(items, ctx, notif_state, clipboard);
                }
                Err(error) => {
                    emit_diagnostic(
                        ctx.on_event,
                        format!("<- mesh 00150323 MessageCenter decode error: {error}"),
                    );
                }
            }
        } else if module_id == 0 {
            self.handle_mesh_sync(&plain, ctx, notif_state)?;
        }
        Ok(false)
    }

    fn handle_message_center<P: Pasteboard>(
        &mut self,
        items: Vec<mc_proto::message_center::TopicItem>,
        ctx: &InboundContext<'_>,
        notif_state: &mut NotificationRuntimeState,
        clipboard: Option<&mut ClipboardBridge<P>>,
    ) {
        let InboundContext {
            socket,
            now,
            identity_bundle,
            on_event,
            ..
        } = *ctx;
        let mut clipboard_ref = clipboard;
        let mut pending_notif_payloads: Vec<Vec<u8>> = Vec::new();
        for item in items {
            if item.static_topic_id == Some(STATIC_TOPIC_ID_CLIPBOARD)
                || item.topic_name == CLIPBOARD_TOPIC_NAME
            {
                let clip = match BroadcastMessage::decode(&item.base, &item.extend) {
                    Ok(clip) => clip,
                    Err(error) => {
                        emit_diagnostic(
                            on_event,
                            format!(
                                "<- clipboard broadcast decode failed from {} (seq={}, base={}B, extend={}B): {error}",
                                self.peer_did,
                                item.seq,
                                item.base.len(),
                                item.extend.len()
                            ),
                        );
                        continue;
                    }
                };
                if let Some(bridge) = clipboard_ref.as_deref_mut() {
                    let (base, extend) = clip.encode();
                    let pkt = ClipPacket {
                        sequence: u64::from(item.seq),
                        source_did: self.peer_did.clone(),
                        base,
                        extend,
                        full_text: None,
                    };
                    match bridge.apply_remote_packet(&pkt) {
                        Ok(Some(text)) => {
                            if let Some(cb) = on_event {
                                cb(crate::NativeEvent::ClipboardReceived {
                                    source_did: self.peer_did.clone(),
                                    preview: truncate_preview(&text, CLIPBOARD_PREVIEW_CHARS),
                                    char_count: text.chars().count(),
                                    text: text.clone(),
                                });
                            }
                            println!(
                                "<= clipboard synced from {} via 00150323 MessageCenter ({} chars)",
                                self.peer_did,
                                text.chars().count()
                            );
                        }
                        Ok(None) => {}
                        Err(error) => {
                            emit_diagnostic(
                                on_event,
                                format!(
                                    "<- failed to apply remote clipboard from {} via 00150323 MessageCenter: {error}",
                                    self.peer_did
                                ),
                            );
                        }
                    }
                }
            } else if notif_state.enabled
                && self
                    .mesh
                    .as_ref()
                    .is_some_and(|mesh| mesh.synced && mesh.account_peer.is_some())
                && item.topic_name == TOPIC_NOTIFI_TRANS
            {
                self.handle_notification_message(
                    &item.extend,
                    notif_state,
                    clipboard_ref.as_deref_mut(),
                    identity_bundle,
                    on_event,
                    &mut pending_notif_payloads,
                );
            }
        }
        if !pending_notif_payloads.is_empty()
            && let Some(local_did) = identity_bundle.and_then(|b| b.parsed_did_short().ok())
        {
            for payload in pending_notif_payloads {
                if let Err(err) = self.send_notification_topic(socket, now, local_did, &payload) {
                    eprintln!("-> mesh 00150323 send notifi_trans follow-up failed: {err}");
                }
            }
        }
    }

    fn handle_notification_message<P: Pasteboard>(
        &mut self,
        extend: &[u8],
        notif_state: &mut NotificationRuntimeState,
        clipboard: Option<&mut ClipboardBridge<P>>,
        identity_bundle: Option<&IdentityCertBundle>,
        on_event: Option<&dyn Fn(crate::NativeEvent)>,
        pending_notif_payloads: &mut Vec<Vec<u8>>,
    ) {
        let peer_did = self.peer_did.clone();
        let peer_addr = self.remote.to_string();
        let Some(mesh) = self.mesh.as_mut() else {
            return;
        };
        let Some(account_peer) = mesh.account_peer else {
            return;
        };
        match decode_notif_trans(extend) {
            Ok(InboundNotifTrans::Notification(msg)) => {
                let route = NotificationRoute {
                    peer_did: &peer_did,
                    peer_addr: &peer_addr,
                    identity_bundle,
                    on_event,
                };
                handle_phone_notification(
                    mesh,
                    *msg,
                    notif_state,
                    clipboard,
                    pending_notif_payloads,
                    &route,
                    account_peer,
                );
            }
            Ok(InboundNotifTrans::SubscribeCallback { code, results }) => {
                let Some(next) = mesh.subscription.acknowledge(code, &results) else {
                    return;
                };
                if matches!(next, NotificationSyncState::Subscribing) {
                    notif_state.schedule_subscribe(Duration::from_millis(100));
                } else if matches!(next, NotificationSyncState::Active { .. })
                    && !mesh.subscription.query_sent
                {
                    mesh.subscription.query_sent = true;
                    pending_notif_payloads.push(encode_query_request());
                    println!(
                        "-> mesh 00150323 queued notifi_trans query for reconciliation on {peer_did}"
                    );
                }
                println!("<= notifi_trans sub_callback from {peer_did}: code={code} -> {next:?}");
                mesh.notifications_denied = !matches!(
                    next,
                    NotificationSyncState::Active { .. } | NotificationSyncState::Subscribing
                );
                notif_state.state = next;
                match &notif_state.state {
                    NotificationSyncState::Active { .. }
                    | NotificationSyncState::SwitchOff
                    | NotificationSyncState::Error { .. }
                    | NotificationSyncState::Disabled => {
                        notif_state.next_subscribe_at = None;
                    }
                    NotificationSyncState::AwaitingPhonePermission => {
                        if notif_state.retry_attempts < NOTIFY_MAX_RETRIES {
                            notif_state.next_subscribe_at =
                                Some(Instant::now() + NOTIFY_RETRY_INTERVAL);
                        }
                    }
                    NotificationSyncState::WaitingMesh | NotificationSyncState::Subscribing => {}
                }
                notif_state.emit_state(&peer_did, on_event);
            }
            Ok(InboundNotifTrans::UnsubscribeCallback { code, .. }) => {
                println!("<= notifi_trans un_sub_callback from {peer_did}: code={code}");
            }
            Ok(InboundNotifTrans::QueryCallback { code, packages }) => {
                handle_notification_query(
                    mesh,
                    code,
                    &packages,
                    notif_state,
                    pending_notif_payloads,
                    &peer_did,
                );
            }
            Ok(InboundNotifTrans::Unknown {
                class_name,
                method_name,
            }) => {
                println!("<- notifi_trans unknown {class_name}.{method_name}");
            }
            Err(err) => {
                eprintln!("<- notifi_trans JSON decode error: {err}");
            }
        }
    }

    fn handle_mesh_sync(
        &mut self,
        plain: &[u8],
        ctx: &InboundContext<'_>,
        notif_state: &mut NotificationRuntimeState,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let InboundContext {
            socket,
            now,
            local_name,
            identity_bundle,
            on_event,
            ..
        } = *ctx;
        let Some(mesh) = self.mesh.as_mut() else {
            return Ok(());
        };
        let Ok(outer) = mc_proto::pb::decode(&plain[1..]) else {
            return Ok(());
        };
        let sync_type = mc_proto::pb::varint(&outer, 1);
        if sync_type == Some(1)
            && let Some(bundle) = identity_bundle
        {
            let reply = super::native_send::build_mesh_reply_sync_frame_with_options(
                local_name,
                bundle,
                notif_state.enabled && mesh.account_peer.is_some(),
            );
            let mut body = vec![mesh.peer_seq, 1];
            body.extend_from_slice(&mesh.key.seal(&reply)?);
            let packet = Envelope::new(KIND_ENCRYPTED, body).to_vec();
            send(
                socket,
                self.remote,
                self.endpoint.send_datagrams(&packet, now)?,
            )?;
            mesh.synced = true;
            if let Some(cb) = on_event {
                cb(crate::NativeEvent::MeshSynced {
                    peer_did: self.peer_did.clone(),
                });
            }
            if notif_state.enabled
                && !matches!(notif_state.state, NotificationSyncState::Active { .. })
            {
                notif_state.schedule_subscribe(NOTIFY_INITIAL_SUBSCRIBE_DELAY);
            }
            println!(
                "-> mesh 00150323 sent ReplySyncFrame to peer_seq={} (notification_sync={})",
                mesh.peer_seq, notif_state.enabled
            );
        } else if sync_type == Some(2) {
            println!(
                "<- mesh 00150323 received ReplySyncFrame ({} bytes plaintext)",
                plain.len()
            );
            if notif_state.enabled
                && !matches!(notif_state.state, NotificationSyncState::Active { .. })
            {
                notif_state.schedule_subscribe(Duration::from_millis(100));
            }
        }
        Ok(())
    }

    fn handle_logical_disconnect(&mut self, frame: &Announcement) {
        // HyperOS uses LOGI_CONN_DISCONNECT to tear down a single logical
        // connection without closing KCP. Only clear the 00150323 Mesh when
        // the disconnect targets the Mesh's transaction or sequence ids;
        // disconnecting a sibling file-transfer or hardware channel on the
        // same primary must leave a healthy clipboard Mesh untouched.
        let mesh_matches = self.mesh.as_ref().is_some_and(|mesh| {
            disconnect_matches(frame, mesh.tx, mesh.local_seq, u64::from(mesh.peer_seq))
        });
        let had_mesh = mesh_matches && self.mesh.take().is_some();
        let offer_matches = match &self.offer {
            OfferStage::WaitingStatus {
                transaction,
                local_seq,
                peer_seq,
                service: ServiceKind::Mesh,
            }
            | OfferStage::WaitingAccountFinished {
                transaction,
                local_seq,
                peer_seq,
                service: ServiceKind::Mesh,
                ..
            }
            | OfferStage::WaitingKey {
                transaction,
                local_seq,
                peer_seq,
                service: ServiceKind::Mesh,
            }
            | OfferStage::Protected {
                transaction,
                local_seq,
                peer_seq,
                service: ServiceKind::Mesh,
                ..
            } => disconnect_matches(frame, *transaction, *local_seq, u64::from(*peer_seq)),
            _ => false,
        };
        if offer_matches {
            self.offer = OfferStage::Idle;
        }
        let handshake_matches = match &self.outbound_mesh {
            Some(OutboundMeshStage::Handshake(h)) => {
                disconnect_matches(frame, h.tx(), h.local_seq(), 0)
            }
            Some(OutboundMeshStage::Hello) => {
                frame.sent_at == 0 && frame.sequence == 0 && frame.dest_sequence == 0
            }
            None => false,
        };
        let had_handshake = handshake_matches && self.outbound_mesh.take().is_some();
        if had_mesh || offer_matches || had_handshake {
            self.mesh_disconnected = true;
            if self.channel_sockets.is_empty() && matches!(self.offer, OfferStage::Idle) {
                self.keepalive_enabled = false;
            }
            let reason_desc = frame.disconnect_reason().map_or_else(
                || "none".to_owned(),
                |r| format!("{}({})", r.label(), r.raw_code()),
            );
            println!(
                "<- kind 17 category=4 (LOGI_CONN_DISCONNECT, reason={reason_desc}): cleared 00150323 mesh on {}",
                self.remote
            );
        } else {
            let reason_desc = frame.disconnect_reason().map_or_else(
                || "none".to_owned(),
                |r| format!("{}({})", r.label(), r.raw_code()),
            );
            println!(
                "<- kind 17 category=4 (LOGI_CONN_DISCONNECT, seq={}, dest={}, reason={reason_desc}): ignored non-mesh disconnect on {}",
                frame.sequence, frame.dest_sequence, self.remote
            );
        }
    }

    fn handle_announcement(
        &mut self,
        message: &Message,
        ctx: &InboundContext<'_>,
        notif_state: &mut NotificationRuntimeState,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let InboundContext {
            socket,
            now,
            offer_mode,
            inbox_dir,
            synergy_staging_dir,
            auto_accept,
            identity_bundle,
            trust_state,
            on_event,
            ..
        } = *ctx;
        let Ok(frame) = Announcement::parse(&message.bytes) else {
            println!("<- kind 17 control, {} bytes", message.bytes.len());
            return Ok(());
        };
        if frame.category == 4 {
            self.handle_logical_disconnect(&frame);
            return Ok(());
        }
        match self.advance_outbound_mesh(ctx, &frame, notif_state) {
            Ok(true) => return Ok(()),
            Ok(false) => {}
            Err(error) => {
                eprintln!("<- outbound mesh 00150323 error: {error}");
                if let Some(cb) = on_event {
                    cb(crate::NativeEvent::ClipboardFailed {
                        error: error.to_string(),
                    });
                }
                return Ok(());
            }
        }
        if self.advance_outbound_synergy(socket, now, &frame, identity_bundle)? {
            return Ok(());
        }
        if let Some(body) = &frame.protected_body {
            println!("<- kind 17 protected body, {} bytes", body.len());
        } else if frame.category == 5 && !frame.services.is_empty() {
            let meta: Vec<(u64, u64, usize)> = frame
                .services
                .iter()
                .map(|s| (s.medium, s.capability, s.cache.len()))
                .collect();
            println!(
                "<- kind 17 category={} seq={} services={:?} meta={meta:?}",
                frame.category,
                frame.sequence,
                frame.names()
            );
        } else {
            println!(
                "<- kind 17 category={} services={:?}",
                frame.category,
                frame.names()
            );
        }
        if offer_mode != OfferMode::Observe {
            self.advance_offer(
                socket,
                now,
                &frame,
                offer_mode,
                inbox_dir,
                synergy_staging_dir,
                auto_accept,
                identity_bundle,
                trust_state,
            )?;
        }
        Ok(())
    }

    fn handle_outbound_hello(
        &mut self,
        ctx: &InboundContext<'_>,
        peer_hello: &Hello,
    ) -> Result<bool, Box<dyn std::error::Error>> {
        let InboundContext {
            socket,
            now,
            identity_bundle,
            on_event,
            ..
        } = *ctx;
        self.outbound_mesh = None;
        let Some(bundle) = identity_bundle else {
            return Ok(false);
        };
        if !peer_hello
            .device
            .account_hash
            .eq_ignore_ascii_case(&bundle.uid_hash_hex)
        {
            if let Some(cb) = on_event {
                cb(crate::NativeEvent::ClipboardFailed {
                    error: "对端账号哈希与本地登录凭据不一致，无法建立同账号剪贴板通道".to_owned(),
                });
            }
            return Ok(false);
        }
        self.peer_did.clone_from(&peer_hello.device.device_id);
        if let Some(cb) = on_event {
            cb(crate::NativeEvent::PeerConnected {
                peer_did: self.peer_did.clone(),
                peer_addr: self.remote.to_string(),
                same_account: true,
                device_type: u8::try_from(peer_hello.device.device_type)
                    .ok()
                    .filter(|&dt| dt != 0),
            });
        }
        let tx = super::native_send::random_tx_id()?;
        let local_seq = self.alloc_local_seq();
        let (handshake, offer) = MeshInitiator::start(bundle, tx, local_seq);
        send(
            socket,
            self.remote,
            self.endpoint.send_datagrams(&offer, now)?,
        )?;
        self.outbound_mesh = Some(OutboundMeshStage::Handshake(handshake));
        Ok(true)
    }

    #[allow(clippy::too_many_lines, clippy::too_many_arguments)]
    fn advance_offer(
        &mut self,
        socket: &UdpSocket,
        now: u32,
        frame: &Announcement,
        mode: OfferMode,
        inbox_dir: &Path,
        synergy_staging_dir: Option<&Path>,
        auto_accept: bool,
        identity_bundle: Option<&IdentityCertBundle>,
        trust_state: &TrustRuntimeState,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let transaction = frame.sent_at;
        let current = std::mem::replace(&mut self.offer, OfferStage::Idle);
        let (next, label, reply) = match (current, frame.file_auth_request, &frame.account_pair) {
            (_, _, _) if let Some(service) = offered_service(frame) => {
                let local_seq = self.alloc_local_seq();
                let peer_seq = u8::try_from(frame.sequence).unwrap_or(1);
                let uid_feature = identity_bundle
                    .filter(|b| self.peer_account_hash.eq_ignore_ascii_case(&b.uid_hash_hex))
                    .map(|b| mc_identity::account_pair::build_uid_feature(&b.user_id));
                let trust_level = if uid_feature.is_some() {
                    announce::TRUST_LEVEL_SAME_ACCOUNT
                } else {
                    announce::TRUST_LEVEL_EVERY_ONE
                };
                (
                    OfferStage::WaitingStatus {
                        transaction,
                        local_seq,
                        peer_seq,
                        service,
                    },
                    "offer acknowledgement",
                    announce::build_offer_ack_with_seq(
                        transaction,
                        trust_level,
                        uid_feature.as_deref(),
                        local_seq,
                        u64::from(peer_seq),
                    ),
                )
            }
            (
                OfferStage::WaitingStatus {
                    transaction: expected,
                    local_seq,
                    peer_seq,
                    service,
                },
                _,
                Some(AccountPairMessage::ClientNotify(client_km)),
            ) if expected == transaction
                && frame.category == 6
                && let Some(bundle) = identity_bundle =>
            {
                match AccountPairResponder::respond_client_notify(bundle, client_km) {
                    Ok((responder, server_km, encrypted_cred)) => (
                        OfferStage::WaitingAccountFinished {
                            transaction,
                            local_seq,
                            peer_seq,
                            service,
                            responder: Box::new(responder),
                        },
                        "account pair server notify",
                        announce::build_account_server_notify_with_seq(
                            &server_km.random,
                            &server_km.point,
                            &encrypted_cred,
                            transaction,
                            local_seq,
                            u64::from(peer_seq),
                        ),
                    ),
                    Err(error) => {
                        eprintln!(
                            "<- account pair notify failed ({error}); falling back to signed-out"
                        );
                        (
                            OfferStage::WaitingKey {
                                transaction,
                                local_seq,
                                peer_seq,
                                service,
                            },
                            "signed-out status",
                            announce::build_file_signed_out_response_with_seq(
                                transaction,
                                local_seq,
                                u64::from(peer_seq),
                            ),
                        )
                    }
                }
            }
            (
                OfferStage::WaitingAccountFinished {
                    transaction: expected,
                    local_seq,
                    peer_seq,
                    service,
                    responder,
                },
                _,
                Some(AccountPairMessage::ClientFinished {
                    encrypted_cred,
                    private_data,
                }),
            ) if expected == transaction && frame.category == 6 => {
                match responder.finish_client_finished(encrypted_cred) {
                    Ok((session_proof, key, peer_did)) => {
                        println!(
                            "<- same-account mutual auth succeeded (trust_level = 10, peer did {peer_did}, private_data={} B)",
                            private_data.len()
                        );
                        let finished = announce::build_account_server_finished_with_seq(
                            &session_proof,
                            transaction,
                            local_seq,
                            u64::from(peer_seq),
                        );
                        send(
                            socket,
                            self.remote,
                            self.endpoint.send_datagrams(&finished, now)?,
                        )?;
                        println!("-> account pair server finished ({} bytes)", finished.len());

                        let mut resolved_service = service;
                        let mut response_sent = false;
                        let mut port_request = None;
                        if !private_data.is_empty()
                            && matches!(mode, OfferMode::ConfirmLink | OfferMode::ReceiveFiles)
                            && let ProtectedFrame::Request(request, req_service) =
                                inspect_protected(&key, private_data, false)
                        {
                            resolved_service = req_service;
                            port_request = inspect_port_request(&request.private_data);
                            let response = key.seal(&logical::connection_response(0, &[]))?;
                            let reply = announce::wrap_protected_with_seq(
                                transaction,
                                &response,
                                local_seq,
                                u64::from(peer_seq),
                            );
                            send(
                                socket,
                                self.remote,
                                self.endpoint.send_datagrams(&reply, now)?,
                            )?;
                            response_sent = true;
                            println!(
                                "-> protected logical connection response for inline QuickConnect ({} bytes, local_seq={local_seq}, peer_seq={peer_seq})",
                                reply.len()
                            );
                            if resolved_service == ServiceKind::Mesh {
                                self.mesh = Some(MeshChannel {
                                    app_query: None,
                                    subscription: Subscription::default(),
                                    notifications_denied: false,
                                    reactive_unsub_sent: HashSet::new(),
                                    tx: transaction,
                                    local_seq,
                                    peer_seq,
                                    mc_seq: 1,
                                    key: Box::new(key),
                                    account_peer: DidShort::parse(&self.peer_did).ok(),
                                    synced: false,
                                    pending_sync: None,
                                });
                                self.offer = OfferStage::Idle;
                                return Ok(());
                            }
                        }

                        self.offer = OfferStage::Protected {
                            account_peer: DidShort::parse(&self.peer_did).ok(),
                            transaction,
                            local_seq,
                            peer_seq,
                            service: resolved_service,
                            key: Box::new(key),
                            response_sent,
                            port_request,
                        };
                        return Ok(());
                    }
                    Err(error) => {
                        eprintln!("<- account pair verification failed: {error}");
                        self.offer = OfferStage::Idle;
                        return Ok(());
                    }
                }
            }
            (
                OfferStage::WaitingStatus {
                    transaction: expected,
                    local_seq,
                    peer_seq,
                    service,
                },
                None,
                None,
            ) if expected == transaction && frame.category == 6 => (
                OfferStage::WaitingStatus {
                    transaction: expected,
                    local_seq,
                    peer_seq,
                    service,
                },
                "signed-out fallback for cached-session auth",
                announce::build_file_signed_out_response_with_seq(
                    transaction,
                    local_seq,
                    u64::from(peer_seq),
                ),
            ),
            (
                OfferStage::WaitingStatus {
                    transaction: expected,
                    local_seq,
                    peer_seq,
                    service,
                },
                Some(FileAuthRequest::Status),
                _,
            ) if expected == transaction && frame.category == 6 => (
                OfferStage::WaitingKey {
                    transaction,
                    local_seq,
                    peer_seq,
                    service,
                },
                "signed-out status",
                announce::build_file_signed_out_response_with_seq(
                    transaction,
                    local_seq,
                    u64::from(peer_seq),
                ),
            ),
            (
                OfferStage::WaitingStatus {
                    transaction: expected,
                    local_seq,
                    peer_seq,
                    service,
                }
                | OfferStage::WaitingKey {
                    transaction: expected,
                    local_seq,
                    peer_seq,
                    service,
                },
                Some(FileAuthRequest::Key(peer)),
                _,
            ) if expected == transaction && frame.category == 6 => {
                let (response, key) = match RecordKey::respond(&peer) {
                    Ok(response) => response,
                    Err(error) => {
                        eprintln!("<- ignored file key exchange: {error}");
                        self.offer = OfferStage::WaitingKey {
                            transaction: expected,
                            local_seq,
                            peer_seq,
                            service,
                        };
                        return Ok(());
                    }
                };
                (
                    OfferStage::Protected {
                        account_peer: None,
                        transaction,
                        local_seq,
                        peer_seq,
                        service,
                        key: Box::new(key),
                        response_sent: false,
                        port_request: None,
                    },
                    "fresh public key",
                    announce::build_file_key_response_with_seq(
                        &response.random,
                        &response.point,
                        transaction,
                        local_seq,
                        u64::from(peer_seq),
                    ),
                )
            }
            (
                OfferStage::Protected {
                    account_peer,
                    transaction: expected,
                    local_seq,
                    peer_seq,
                    mut service,
                    key,
                    mut response_sent,
                    mut port_request,
                },
                _,
                _,
            ) if expected == transaction => {
                let Some(body) = frame.protected_body.as_deref() else {
                    self.offer = OfferStage::Protected {
                        account_peer,
                        transaction: expected,
                        local_seq,
                        peer_seq,
                        service,
                        key,
                        response_sent,
                        port_request,
                    };
                    return Ok(());
                };
                match inspect_protected(&key, body, response_sent) {
                    ProtectedFrame::Request(request, req_service)
                        if matches!(mode, OfferMode::ConfirmLink | OfferMode::ReceiveFiles) =>
                    {
                        service = req_service;
                        port_request = inspect_port_request(&request.private_data);
                        let response = key.seal(&logical::connection_response(0, &[]))?;
                        let reply = announce::wrap_protected_with_seq(
                            transaction,
                            &response,
                            local_seq,
                            u64::from(peer_seq),
                        );
                        send(
                            socket,
                            self.remote,
                            self.endpoint.send_datagrams(&reply, now)?,
                        )?;
                        response_sent = true;
                        println!(
                            "-> protected logical connection response ({} bytes, local_seq={local_seq}, peer_seq={peer_seq})",
                            reply.len()
                        );
                        if service == ServiceKind::Mesh {
                            println!(
                                "<- mesh 00150323 logical channel ready (local_seq={local_seq}, peer_seq={peer_seq})"
                            );
                            self.mesh = Some(MeshChannel {
                                app_query: None,
                                subscription: Subscription::default(),
                                notifications_denied: false,
                                reactive_unsub_sent: HashSet::new(),
                                tx: transaction,
                                local_seq,
                                peer_seq,
                                mc_seq: 1,
                                key,
                                account_peer,
                                synced: false,
                                pending_sync: None,
                            });
                            self.offer = OfferStage::Idle;
                            return Ok(());
                        }
                    }
                    ProtectedFrame::Accepted if service == ServiceKind::Mesh => {
                        println!(
                            "<- mesh 00150323 logical channel ready (local_seq={local_seq}, peer_seq={peer_seq})"
                        );
                        self.mesh = Some(MeshChannel {
                            app_query: None,
                            subscription: Subscription::default(),
                            notifications_denied: false,
                            reactive_unsub_sent: HashSet::new(),
                            tx: transaction,
                            local_seq,
                            peer_seq,
                            mc_seq: 1,
                            key,
                            account_peer,
                            synced: false,
                            pending_sync: None,
                        });
                        self.offer = OfferStage::Idle;
                        return Ok(());
                    }
                    ProtectedFrame::Accepted if let Some(request) = port_request.take() => {
                        let channel_inbox_dir = if service == ServiceKind::Synergy {
                            synergy_staging_dir.unwrap_or(inbox_dir)
                        } else {
                            inbox_dir
                        };
                        let (mut channel_socket, reply) = open_channel_socket(
                            &key,
                            &request,
                            peer_seq,
                            service,
                            mode == OfferMode::ReceiveFiles,
                            auto_accept,
                            channel_inbox_dir.to_path_buf(),
                            trust_state,
                        )?;
                        channel_socket.logical_tx = expected;
                        channel_socket.local_seq = local_seq;
                        channel_socket.peer_seq = u64::from(peer_seq);
                        send(
                            socket,
                            self.remote,
                            self.endpoint.send_datagrams(&reply, now)?,
                        )?;
                        println!(
                            "-> protected channel response ({:?}, peer_seq={peer_seq}), listening on UDP {}",
                            channel_socket.service_kind,
                            channel_socket.socket.local_addr()?.port()
                        );
                        self.channel_sockets.push(channel_socket);
                        self.offer = OfferStage::Idle;
                        return Ok(());
                    }
                    _ => {}
                }
                self.offer = OfferStage::Protected {
                    account_peer,
                    transaction: expected,
                    local_seq,
                    peer_seq,
                    service,
                    key,
                    response_sent,
                    port_request,
                };
                return Ok(());
            }
            (other, _, _) => {
                self.offer = other;
                return Ok(());
            }
        };
        send(
            socket,
            self.remote,
            self.endpoint.send_datagrams(&reply, now)?,
        )?;
        self.offer = next;
        println!("-> {label} ({} bytes)", reply.len());
        Ok(())
    }

    fn flush(
        &mut self,
        socket: &UdpSocket,
        started: Instant,
    ) -> Result<(), Box<dyn std::error::Error>> {
        send(
            socket,
            self.remote,
            self.endpoint.flush_datagrams(super::link_tick(started))?,
        )?;
        Ok(())
    }

    fn poll_channel_socket<P: Pasteboard>(
        &mut self,
        now: u32,
        trust_state: &mut TrustRuntimeState,
        mut clipboard: Option<&mut ClipboardBridge<P>>,
        on_event: Option<&dyn Fn(crate::NativeEvent)>,
    ) -> bool {
        let mut any_active = false;
        let mut idx = 0;
        while idx < self.channel_sockets.len() {
            match self.channel_sockets[idx].poll(
                self.remote,
                self.remote.ip(),
                &self.peer_did,
                now,
                trust_state,
                clipboard.as_deref_mut(),
                on_event,
            ) {
                Ok(active) => {
                    any_active |= active;
                    idx += 1;
                }
                Err(error) => {
                    eprintln!("<- channel socket: {error}");
                    let channel = self.channel_sockets.remove(idx);
                    let error = error.to_string();
                    match channel.service_kind {
                        ServiceKind::FileTransfer => {
                            if should_report_file_channel_error(&channel) {
                                if let Some(cb) = on_event {
                                    cb(crate::NativeEvent::FileReceiveFailed {
                                        stream_id: 0,
                                        error,
                                    });
                                }
                            } else {
                                emit_diagnostic(
                                    on_event,
                                    format!(
                                        "<- file transfer channel closed after completion: {error}"
                                    ),
                                );
                            }
                        }
                        ServiceKind::Clipboard | ServiceKind::Mesh => {
                            if let Some(cb) = on_event {
                                cb(crate::NativeEvent::ClipboardFailed { error });
                            }
                        }
                        ServiceKind::TrustService
                        | ServiceKind::CameraP2p
                        | ServiceKind::DistributedHardware
                        | ServiceKind::Synergy => {}
                    }
                }
            }
        }
        any_active
    }
}

fn should_report_file_channel_error(channel: &ChannelSocket) -> bool {
    !channel.active_transfer_streams.is_empty()
        || channel.pending_file_offer.is_some()
        || (channel.completed_transfer_streams.is_empty() && channel.completed_tasks == 0)
}

pub(crate) struct MirrorPrimaryBridge {
    socket: UdpSocket,
    session: Link,
    trust_state: TrustRuntimeState,
    started: Instant,
    local_name: String,
    pending_messages: Vec<Message>,
    drag_staging_dir: PathBuf,
    /// Whether a phone share may reuse this mirror primary link. `HyperOS`
    /// sometimes targets the most recently registered `00150323` entry, which
    /// is this link after pre-cast; rejecting that offer makes the phone stay
    /// on「等待中」even though the receiver could save the file.
    receive_file_offers: bool,
    /// Final inbox for ordinary phone shares arriving on this primary. Synergy
    /// drag-out files stay in `drag_staging_dir` until the mirror window
    /// publishes them with its drag-out feedback.
    file_inbox_dir: Option<PathBuf>,
}

impl MirrorPrimaryBridge {
    pub(crate) fn from_primary(
        mut primary: super::native_send::PrimaryClient,
        peer_hello: &Hello,
        local_name: String,
        identity: DidShort,
        user_id: String,
        rsa_pub_pkcs1: Option<Vec<u8>>,
        touch_id_available: bool,
    ) -> io::Result<Self> {
        let pending_messages = primary.take_queued();
        let started = primary.started;
        let socket = primary.socket;
        socket.set_nonblocking(true)?;
        let session = Link {
            endpoint: primary.endpoint,
            remote: primary.peer,
            peer_did: peer_hello.device.device_id.clone(),
            peer_account_hash: peer_hello.device.account_hash.clone(),
            last_seen: primary.last_rx,
            keepalive_enabled: true,
            last_ping: primary.last_ping,
            offer: OfferStage::Idle,
            outbound_mesh: None,
            outbound_synergy: None,
            // Logical connection net IDs 1..=2 may have been used by pre-cast `00150323`
            // and `com.xiaomi.mirror:cast` on this primary link.
            next_local_seq: 3,
            channel_sockets: Vec::new(),
            mesh: None,
            mesh_disconnected: false,
        };
        let mut trust_state = TrustRuntimeState::new(identity.to_text(), user_id);
        trust_state.rsa_pub_pkcs1 = rsa_pub_pkcs1;
        trust_state.touch_id_available = touch_id_available;
        let drag_staging_dir = std::env::temp_dir().join("mi-connect-lite-drag");
        Ok(Self {
            socket,
            session,
            trust_state,
            started,
            local_name,
            pending_messages,
            drag_staging_dir,
            receive_file_offers: false,
            file_inbox_dir: None,
        })
    }

    /// Re-attaches an authenticated `00150323` Mesh key from a setup handshake to
    /// the primary that carried it, so encrypted replies on that link are not
    /// silently dropped after the transport wrapper changes.
    pub(crate) fn restore_shared_mesh(
        &mut self,
        mesh_session: Option<super::native_send::MeshSession>,
    ) {
        let Some((tx, peer_seq, key)) =
            mesh_session.and_then(super::native_send::MeshSession::into_shared_mesh)
        else {
            return;
        };
        self.session.mesh = Some(MeshChannel {
            app_query: None,
            subscription: Subscription::default(),
            notifications_denied: false,
            reactive_unsub_sent: HashSet::new(),
            account_peer: DidShort::parse(&self.session.peer_did).ok(),
            tx,
            local_seq: 1,
            peer_seq,
            mc_seq: 1,
            key,
            synced: true,
            pending_sync: None,
        });
    }

    /// Accepts phone `miLyraShareTransfer` offers arriving on the mirror primary
    /// link and publishes them straight into the normal receiver inbox.
    pub(crate) fn enable_file_receive(&mut self, inbox_dir: PathBuf) {
        let _ = std::fs::create_dir_all(&inbox_dir);
        self.file_inbox_dir = Some(inbox_dir);
        self.receive_file_offers = true;
    }

    pub(crate) fn poll(
        &mut self,
        identity_bundle: Option<&IdentityCertBundle>,
        on_event: &dyn Fn(crate::NativeEvent),
    ) -> Result<(), Box<dyn std::error::Error>> {
        self.poll_inner::<NoopPasteboard>(identity_bundle, None, on_event)
    }

    fn poll_inner<P: Pasteboard>(
        &mut self,
        identity_bundle: Option<&IdentityCertBundle>,
        mut clipboard: Option<&mut ClipboardBridge<P>>,
        on_event: &dyn Fn(crate::NativeEvent),
    ) -> Result<(), Box<dyn std::error::Error>> {
        let now = super::link_tick(self.started);
        if self.session.last_ping.elapsed() >= Duration::from_secs(15) {
            let own = self.session.endpoint.take_counter();
            let ping = Endpoint::keepalive_envelope(&Endpoint::build_ping(own));
            send(
                &self.socket,
                self.session.remote,
                self.session.endpoint.send_datagrams(&ping, now)?,
            )?;
            self.session.last_ping = Instant::now();
        }

        let mut notif_state = NotificationRuntimeState::new(false, notification_config_path());
        let (offer_mode, auto_accept) = if self.receive_file_offers {
            (OfferMode::ReceiveFiles, true)
        } else {
            (OfferMode::ConfirmLink, false)
        };
        let inbox_dir = self
            .file_inbox_dir
            .as_deref()
            .unwrap_or(&self.drag_staging_dir);
        let ctx = InboundContext {
            socket: &self.socket,
            now,
            local_name: &self.local_name,
            offer_mode,
            inbox_dir,
            synergy_staging_dir: Some(&self.drag_staging_dir),
            auto_accept,
            identity_bundle,
            trust_state: &self.trust_state,
            on_event: Some(on_event),
        };
        for message in std::mem::take(&mut self.pending_messages) {
            self.session.last_seen = Instant::now();
            let _ = self.session.handle_message(
                &message,
                &ctx,
                &mut notif_state,
                clipboard.as_deref_mut(),
            )?;
        }

        let mut buf = [0_u8; 4096];
        loop {
            match self.socket.recv_from(&mut buf) {
                Ok((len, from)) if from == self.session.remote => {
                    self.session.last_seen = Instant::now();
                    let messages = self.session.endpoint.receive(&buf[..len], now)?;
                    let _ = self.session.flush(&self.socket, self.started);
                    for message in messages {
                        let _ = self.session.handle_message(
                            &message,
                            &ctx,
                            &mut notif_state,
                            clipboard.as_deref_mut(),
                        )?;
                    }
                }
                Ok(_) => {}
                Err(error)
                    if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) =>
                {
                    break;
                }
                Err(error) if crate::udp_recv_error_is_benign(&error) => {}
                Err(error) => return Err(error.into()),
            }
        }

        let _ = self.session.flush(&self.socket, self.started);
        if self
            .session
            .poll_channel_socket(now, &mut self.trust_state, clipboard, Some(on_event))
        {
            self.session.last_seen = Instant::now();
        }
        if self.receive_file_offers {
            for channel in &mut self.session.channel_sockets {
                for file in channel.received_files.drain(..) {
                    let filename = file
                        .path
                        .file_name()
                        .and_then(|name| name.to_str())
                        .unwrap_or("file")
                        .to_owned();
                    on_event(crate::NativeEvent::FileReceived {
                        stream_id: file.stream_id,
                        path: file.path.display().to_string(),
                        filename,
                        bytes: file.bytes,
                        sha256_hex: hex_digest(&file.sha256),
                    });
                }
            }
        }
        Ok(())
    }

    pub(crate) fn start_outbound_synergy(
        &mut self,
        session_id: u64,
        paths: Vec<PathBuf>,
        identity_bundle: Option<&IdentityCertBundle>,
        event_tx: std::sync::mpsc::Sender<SynergyEvent>,
    ) -> Result<(), String> {
        let now = super::link_tick(self.started);
        let uid_feature = identity_bundle
            .filter(|b| {
                self.session
                    .peer_account_hash
                    .eq_ignore_ascii_case(&b.uid_hash_hex)
            })
            .map(|b| mc_identity::account_pair::build_uid_feature(&b.user_id));
        let trust_level = if uid_feature.is_some() {
            announce::TRUST_LEVEL_SAME_ACCOUNT
        } else {
            announce::TRUST_LEVEL_EVERY_ONE
        };
        let tx = super::native_send::random_tx_id().map_err(|e| e.to_string())?;
        let local_seq = self.session.alloc_local_seq();
        let offer = announce::build_service_offer_with_seq(
            mc_mirror::wire::SERVICE_MIRROR_SYNERGY,
            trust_level,
            uid_feature.as_deref(),
            tx,
            local_seq,
        );
        send(
            &self.socket,
            self.session.remote,
            self.session
                .endpoint
                .send_datagrams(&offer, now)
                .map_err(|e| e.to_string())?,
        )
        .map_err(|e| e.to_string())?;
        println!(
            "-> synergy outbound offer {} on mirror primary link (session={session_id}, local_seq={local_seq}, files={}, tx={tx})",
            mc_mirror::wire::SERVICE_MIRROR_SYNERGY,
            paths.len()
        );
        self.session.outbound_synergy = Some(OutboundSynergyStage::OfferAck {
            tx,
            local_seq,
            session_id,
            paths,
            event_tx,
        });
        Ok(())
    }

    pub(crate) fn cancel_drag_session(&mut self, session_id: u64) {
        if let Some(stage) = &self.session.outbound_synergy {
            let matches = session_id == 0
                || match stage {
                    OutboundSynergyStage::OfferAck { session_id: s, .. }
                    | OutboundSynergyStage::AccountPair { session_id: s, .. }
                    | OutboundSynergyStage::LogiResp { session_id: s, .. }
                    | OutboundSynergyStage::PortResp { session_id: s, .. } => *s == session_id,
                };
            if matches {
                self.session.outbound_synergy = None;
            }
        }
    }

    pub(crate) fn drain_synergy_events(&mut self) -> Vec<SynergyEvent> {
        let mut out = Vec::new();
        for ch in &mut self.session.channel_sockets {
            if ch.service_kind == ServiceKind::Synergy {
                out.extend(ch.synergy_events.drain(..));
            }
        }
        out
    }

    pub(crate) fn has_ready_hardware_channel(&self) -> bool {
        self.session
            .channel_sockets
            .iter()
            .any(|ch| ch.service_kind == ServiceKind::DistributedHardware && ch.negotiated)
    }

    pub(crate) fn drain_hardware_payloads(&mut self) -> Vec<Vec<u8>> {
        let mut out = Vec::new();
        for ch in &mut self.session.channel_sockets {
            if ch.service_kind == ServiceKind::DistributedHardware {
                out.extend(ch.hardware_inbox.drain(..));
            }
        }
        out
    }

    pub(crate) fn send_disconnect(&mut self, tx: u64) -> Result<(), Box<dyn std::error::Error>> {
        let now = super::link_tick(self.started);
        let frame = mc_proto::announce::build_disconnect(tx);
        send(
            &self.socket,
            self.session.remote,
            self.session.endpoint.send_datagrams(&frame, now)?,
        )?;
        let _ = self.session.flush(&self.socket, self.started);
        Ok(())
    }

    /// Sends `00150323` `OfflineNotify` (when synced) plus `LOGI_CONN_DISCONNECT`
    /// and briefly pumps KCP so the phone releases any reverse hardware/camera
    /// channel immediately instead of holding the dead port until its ~14 s timeout.
    pub(crate) fn send_graceful_disconnect(
        &mut self,
        bundle: &IdentityCertBundle,
        tx: u64,
        local_seq: u64,
        peer_seq: u64,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let now = super::link_tick(self.started);
        let inbound_channels: Vec<(u64, u64, u64)> = self
            .session
            .channel_sockets
            .iter()
            .filter(|ch| ch.logical_tx != 0)
            .map(|ch| (ch.logical_tx, ch.local_seq, ch.peer_seq))
            .collect();
        for (ch_tx, ch_local, ch_peer) in inbound_channels {
            let frame = mc_proto::announce::build_disconnect_with_seq(ch_tx, ch_local, ch_peer);
            let _ = send(
                &self.socket,
                self.session.remote,
                self.session.endpoint.send_datagrams(&frame, now)?,
            );
        }
        let mesh_ids = self
            .session
            .mesh
            .as_ref()
            .map(|m| (m.tx, m.local_seq, u64::from(m.peer_seq)));
        if self.session.mesh.is_some() {
            let _ =
                self.session
                    .send_mesh_offline_notify(&self.socket, now, &self.local_name, bundle);
        }
        if let Some((mesh_tx, mesh_local, mesh_peer)) = mesh_ids
            && mesh_tx != 0
        {
            let frame =
                mc_proto::announce::build_disconnect_with_seq(mesh_tx, mesh_local, mesh_peer);
            let _ = send(
                &self.socket,
                self.session.remote,
                self.session.endpoint.send_datagrams(&frame, now)?,
            );
        }
        let frame = mc_proto::announce::build_disconnect_with_seq(tx, local_seq, peer_seq);
        let _ = send(
            &self.socket,
            self.session.remote,
            self.session.endpoint.send_datagrams(&frame, now)?,
        );
        let deadline = Instant::now() + Duration::from_millis(60);
        let mut buf = [0_u8; 4096];
        while Instant::now() < deadline {
            let tick = super::link_tick(self.started);
            let _ = self.session.flush(&self.socket, self.started);
            match self.socket.recv_from(&mut buf) {
                Ok((len, from)) if from == self.session.remote => {
                    let _ = self.session.endpoint.receive(&buf[..len], tick);
                }
                Ok(_) => {}
                Err(err) if crate::udp_recv_error_is_benign(&err) => {
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(_) => break,
            }
        }
        Ok(())
    }

    pub(crate) fn update_trust_capability(
        &mut self,
        rsa_pub_pkcs1_hex: Option<&str>,
        touch_id_available: bool,
    ) {
        apply_trust_capability(
            std::iter::once(&mut self.session),
            &mut self.trust_state,
            rsa_pub_pkcs1_hex,
            touch_id_available,
        );
    }

    pub(crate) fn submit_trust_response(
        &mut self,
        request_id: u64,
        ok: bool,
        data_hex: &str,
        error_code: i32,
    ) {
        let now = super::link_tick(self.started);
        let remote = self.session.remote;
        let _ = apply_submit_trust_response(
            std::iter::once((&remote, &mut self.session)),
            &mut self.trust_state,
            now,
            request_id,
            ok,
            data_hex,
            error_code,
        );
    }
}

fn cross_subnet_warning(peer: IpAddr, interfaces: &[(Ipv4Addr, Ipv4Addr)]) -> Option<String> {
    let IpAddr::V4(peer_v4) = peer else {
        return None;
    };
    if peer_v4.is_loopback() || interfaces.is_empty() {
        return None;
    }
    let peer_bits = u32::from(peer_v4);
    let same_subnet = interfaces.iter().any(|&(ip, mask)| {
        let mask_bits = u32::from(mask);
        mask_bits != 0 && (u32::from(ip) & mask_bits) == (peer_bits & mask_bits)
    });
    if same_subnet {
        return None;
    }
    let local_list = interfaces
        .iter()
        .map(|(ip, _)| ip.to_string())
        .collect::<Vec<_>>()
        .join(", ");
    Some(format!(
        "<- 注意：对端 {peer_v4} 与本机可用网卡（{local_list}）不在同一子网，若正在使用 USB 共享网络，手机→电脑传文件与相机回连可能会超时，请让双方连接同一 Wi-Fi"
    ))
}

fn emit_diagnostic(on_event: Option<&dyn Fn(crate::NativeEvent)>, message: String) {
    eprintln!("{message}");
    if let Some(cb) = on_event {
        cb(crate::NativeEvent::DiagnosticLog { message });
    }
}

pub(crate) fn truncate_preview(text: &str, max_chars: usize) -> String {
    let mut out = String::new();
    let mut chars = text.chars();
    for _ in 0..max_chars {
        let Some(ch) = chars.next() else {
            return out;
        };
        out.push(ch);
    }
    if chars.next().is_some() {
        out.push('…');
    }
    out
}

/// Character budget of the clipboard text previews carried by
/// [`crate::NativeEvent::ClipboardReceived`] and
/// [`crate::NativeEvent::ClipboardSent`].
pub(crate) const CLIPBOARD_PREVIEW_CHARS: usize = 120;

/// Truncated text preview of the clipboard text being sent to a peer.
pub(crate) fn clipboard_packet_preview(pkt: &ClipPacket) -> String {
    pkt.plain_text()
        .map_or_default(|text| truncate_preview(&text, CLIPBOARD_PREVIEW_CHARS))
}

enum ProtectedFrame {
    Request(ConnectionRequest, ServiceKind),
    Accepted,
    Ignore,
}

fn inspect_port_request(private_data: &[u8]) -> Option<PortRequest> {
    match PortRequest::from_user_info(private_data) {
        Ok(Some(request)) => {
            println!(
                "<- embedded port request for peer channel {}",
                request.peer_channel
            );
            Some(request)
        }
        Ok(None) => {
            println!("<- no embedded port request");
            None
        }
        Err(error) => {
            eprintln!("<- channel port request: {error}");
            None
        }
    }
}

fn inspect_protected(key: &RecordKey, body: &[u8], response_sent: bool) -> ProtectedFrame {
    let plaintext = match key.open(body) {
        Ok(plaintext) => plaintext,
        Err(error) => {
            eprintln!("<- could not open protected logical frame: {error}");
            return ProtectedFrame::Ignore;
        }
    };
    if response_sent {
        return match logical::response_ack_status(&plaintext) {
            Ok(status) => {
                println!("<- authenticated logical acknowledgement, status {status}");
                if status == 0 {
                    ProtectedFrame::Accepted
                } else {
                    ProtectedFrame::Ignore
                }
            }
            Err(error) => {
                eprintln!("<- unexpected authenticated frame: {error}");
                ProtectedFrame::Ignore
            }
        };
    }
    let request = match ConnectionRequest::decode(&plaintext) {
        Ok(request) => request,
        Err(error) => {
            eprintln!("<- invalid authenticated logical request: {error}");
            return ProtectedFrame::Ignore;
        }
    };
    println!(
        "<- authenticated logical request for {:?}, {} bytes ({} bytes of service data)",
        request.service,
        plaintext.len(),
        request.private_data.len()
    );
    if let Some(kind) = classify_service(&request.service) {
        ProtectedFrame::Request(request, kind)
    } else {
        ProtectedFrame::Ignore
    }
}

#[allow(clippy::too_many_arguments)]
fn open_channel_socket(
    key: &RecordKey,
    request: &PortRequest,
    peer_seq: u8,
    service_kind: ServiceKind,
    receive_files: bool,
    auto_accept: bool,
    inbox_dir: PathBuf,
    trust_state: &TrustRuntimeState,
) -> Result<(ChannelSocket, Vec<u8>), Box<dyn std::error::Error>> {
    let socket = UdpSocket::bind(("0.0.0.0", 0))?;
    socket.set_nonblocking(true)?;
    let mut random = [0; 32];
    SystemRandom::new()
        .fill(&mut random)
        .map_err(|_| io::Error::other("could not generate the channel random value"))?;
    let plaintext = channel::port_response(
        request.peer_channel,
        PROBE_CHANNEL_ID,
        socket.local_addr()?.port(),
        &random,
    );
    let mut body = vec![peer_seq, 1];
    body.extend_from_slice(&key.seal(&plaintext)?);
    let packet = Envelope::new(KIND_ENCRYPTED, body).to_vec();
    let trust_session = (service_kind == ServiceKind::TrustService).then(|| {
        TrustChannelSession::new(
            &trust_state.identity_did,
            &trust_state.user_id,
            trust_state.rsa_pub_pkcs1.clone(),
            trust_state.touch_id_available,
        )
    });
    let channel = ChannelSocket {
        socket,
        endpoint: Endpoint::new(),
        transport_key: RecordKey::new(&request.transport_key),
        remote: None,
        service_kind,
        logical_tx: 0,
        local_seq: 0,
        peer_seq: u64::from(peer_seq),
        negotiated: false,
        pending_handshake_at: None,
        peer_mtu: usize::try_from(DEFAULT_CHANNEL_MTU).unwrap_or(65_280),
        file_policy: IncomingFilePolicy::from_flags(receive_files, auto_accept, false),
        pending_file_offer: None,
        inbox_dir,
        reassembler: FragmentReassembler::new(),
        byte_stream: ByteStreamReassembler::new(),
        next_control_serial: 0,
        express_server: None,
        received_files: Vec::new(),
        completed_tasks: 0,
        transfer_manifest: None,
        active_transfer_streams: HashMap::new(),
        completed_transfer_streams: HashMap::new(),
        trust_session,
        hardware_inbox: std::collections::VecDeque::new(),
        synergy_incoming: HashMap::new(),
        synergy_events: std::collections::VecDeque::new(),
    };
    Ok((channel, packet))
}

fn sanitize_synergy_filename(raw: &str) -> String {
    let base = Path::new(raw)
        .file_name()
        .and_then(|n| n.to_str())
        .map(str::trim)
        .filter(|n| !n.is_empty() && *n != "." && *n != "..");
    base.unwrap_or("drag-file").to_owned()
}

fn publish_staged_file(temp_path: &Path, inbox_dir: &Path, filename: &str) -> io::Result<PathBuf> {
    let clean = sanitize_synergy_filename(filename);
    let stem = Path::new(&clean)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(&clean);
    let ext = Path::new(&clean).extension().and_then(|e| e.to_str());
    for attempt in 0..1000_u32 {
        let candidate = if attempt == 0 {
            inbox_dir.join(&clean)
        } else if let Some(ext) = ext {
            inbox_dir.join(format!("{stem}-{attempt}.{ext}"))
        } else {
            inbox_dir.join(format!("{stem}-{attempt}"))
        };
        match std::fs::hard_link(temp_path, &candidate) {
            Ok(()) => {
                let _ = std::fs::remove_file(temp_path);
                return Ok(candidate);
            }
            Err(err) if err.kind() == ErrorKind::AlreadyExists => {}
            Err(err) => return Err(err),
        }
    }
    Err(io::Error::new(
        ErrorKind::AlreadyExists,
        "too many conflicting synergy filenames",
    ))
}

fn hex_digest(bytes: &[u8; 32]) -> String {
    let mut out = String::with_capacity(64);
    for byte in bytes {
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

fn send(socket: &UdpSocket, to: SocketAddr, datagrams: Vec<Vec<u8>>) -> io::Result<()> {
    for datagram in datagrams {
        socket.send_to(&datagram, to)?;
    }
    Ok(())
}

fn offered_service(frame: &Announcement) -> Option<ServiceKind> {
    if frame.category != 5 {
        return None;
    }
    frame
        .services
        .iter()
        .find_map(|service| classify_service(&service.name))
}

fn classify_service(raw: &str) -> Option<ServiceKind> {
    if raw == super::native_send::SERVICE_LYRA_MESH {
        return Some(ServiceKind::Mesh);
    }
    // The phone opens the clipboard channel under one of several package
    // aliases depending on its HyperOS build. We advertise both the
    // `com.milink.service` and `pcmanager` service names, so recognise the
    // full set instead of silently dropping offers for an alias.
    if matches!(
        raw,
        CLIPBOARD_SERVICE
            | "pcmanager:universalClipboard"
            | "com.xiaomi.hyperConnect:universalClipboard"
    ) {
        return Some(ServiceKind::Clipboard);
    }
    if raw == mc_mirror::wire::SERVICE_TRUST_SERVICE {
        return Some(ServiceKind::TrustService);
    }
    if raw == "com.milink.service:cameraP2P" {
        return Some(ServiceKind::CameraP2p);
    }
    if raw == "com.milink.service:distributedHardware" {
        return Some(ServiceKind::DistributedHardware);
    }
    if raw == mc_mirror::wire::SERVICE_MIRROR_SYNERGY || raw == mc_mirror::wire::SERVICE_PC_SYNERGY
    {
        return Some(ServiceKind::Synergy);
    }
    if ServiceName::parse(raw).is_some_and(|name| {
        matches!(
            name.app(),
            AppId::HyperConnect | AppId::MiShareConnectivity | AppId::PcManager
        ) && name.service() == FILE_TRANSFER_SERVICE
    }) {
        return Some(ServiceKind::FileTransfer);
    }
    None
}

fn incoming_hello(datagram: &[u8], now: u32) -> Option<(Endpoint, Hello)> {
    let mut endpoint = Endpoint::new();
    let messages = endpoint.receive(datagram, now).ok()?;
    let request = messages.into_iter().find_map(|message| {
        let hello = Hello::parse(&message.bytes).ok()?;
        (hello.role == 1
            && hello.body_field == 3
            && DidShort::parse(&hello.device.device_id).is_ok())
        .then_some(hello)
    })?;
    Some((endpoint, request))
}

