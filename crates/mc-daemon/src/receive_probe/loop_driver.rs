/// Computes the exact sleep budget for the main receiver loop before the next
/// protocol timer fires, returning `None` when idle with no pending timers so
/// `poll` / `WSAPoll` sleeps in the kernel with zero CPU wakeups.
fn compute_next_wake_deadline(
    has_active_work: bool,
    duration_remaining: Option<Duration>,
    mdns_remaining: Option<Duration>,
    notif_remaining: Option<Duration>,
    clip_poll_remaining: Option<Duration>,
    link_remaining: Option<Duration>,
) -> Option<Duration> {
    let mut best = if has_active_work {
        Some(POLL_INTERVAL)
    } else {
        None
    };
    for candidate in [
        duration_remaining,
        mdns_remaining,
        notif_remaining,
        clip_poll_remaining,
        link_remaining,
    ]
    .into_iter()
    .flatten()
    {
        best = Some(best.map_or(candidate, |cur| cur.min(candidate)));
    }
    best
}

#[allow(
    clippy::too_many_lines,
    clippy::too_many_arguments,
    clippy::unnecessary_wraps
)]
fn run_receiver<P: Pasteboard>(
    socket: &UdpSocket,
    mut responder: Option<&mut Responder>,
    options: &ReceiveOptions<'_>,
    mut clipboard: Option<&mut ClipboardBridge<P>>,
    stop: &std::sync::atomic::AtomicBool,
    commands: Option<&Receiver<ServiceCommand>>,
    on_event: Option<&dyn Fn(crate::NativeEvent)>,
    config_path: &Path,
    app_query: fn(
        &ReceiveOptions<'_>,
        SocketAddr,
        &NotificationSubscriptionConfig,
    ) -> Receiver<Vec<String>>,
) -> Result<LoopSummary, Box<dyn std::error::Error>> {
    const MAX_CONCURRENT_LINKS: usize = 16;

    let started = Instant::now();
    let mut last_clip_poll = Instant::now();
    let mut last_clip_poll_err: Option<String> = None;
    let mut inbox_dir = options.inbox_dir.clone();
    let mut require_approval = false;
    let mut links: HashMap<SocketAddr, Link> = HashMap::new();
    let mut trust_state = TrustRuntimeState::new(
        options.identity.to_text(),
        options
            .identity_bundle
            .as_ref()
            .map_or_else(String::new, |b| b.user_id.clone()),
    );
    let mut notif_state =
        NotificationRuntimeState::new(options.notification_sync, config_path.to_path_buf());
    if let Some(message) = notif_state.config_error.clone() {
        notif_state.state = NotificationSyncState::Error { message };
    }
    notif_state.emit_state("", on_event);
    let mut summary = LoopSummary::default();
    let mut buffer = [0; 4096];
    let mut saved_media_peers: Vec<SocketAddr> = Vec::new();
    let mut media_active = false;
    #[cfg(windows)]
    let win_clip_dirty = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    #[cfg(windows)]
    let win_clip_watcher = if !options.external_clipboard
        && clipboard
            .as_deref()
            .is_some_and(|b| b.pasteboard().supports_os_watcher())
    {
        let local_addr = socket.local_addr().ok().map(|addr| {
            if addr.ip().is_unspecified() {
                match addr {
                    SocketAddr::V4(v4) => {
                        SocketAddr::from((std::net::Ipv4Addr::LOCALHOST, v4.port()))
                    }
                    SocketAddr::V6(v6) => {
                        SocketAddr::from((std::net::Ipv6Addr::LOCALHOST, v6.port()))
                    }
                }
            } else {
                addr
            }
        });
        let nudge_sock = UdpSocket::bind("127.0.0.1:0").ok();
        if let (Some(target), Some(nudge)) = (local_addr, nudge_sock) {
            let dirty = std::sync::Arc::clone(&win_clip_dirty);
            mc_clipboard::pasteboard::WinClipboardWatcher::spawn(move || {
                dirty.store(true, Ordering::Release);
                let _ = nudge.send_to(&[0_u8], target);
            })
        } else {
            None
        }
    } else {
        None
    };
    #[cfg(windows)]
    let win_clip_event_driven = win_clip_watcher.is_some();
    #[cfg(not(windows))]
    let win_clip_event_driven = false;
    let _ = socket.set_read_timeout(Some(POLL_INTERVAL));
    while options
        .duration
        .is_none_or(|limit| started.elapsed() < limit)
        && !stop.load(Ordering::Relaxed)
    {
        if let Some(resp) = responder.as_deref_mut() {
            let _ = resp.announce_if_due();
            let _ = resp.poll();
        }
        let now = super::link_tick(started);
        if let Some(rx) = commands {
            while let Ok(cmd) = rx.try_recv() {
                match &cmd {
                    ServiceCommand::ConnectMesh(peer) => {
                        if let Some(resp) = responder.as_deref_mut() {
                            resp.allow_peer_ip(peer.ip());
                        }
                    }
                    ServiceCommand::AllowPeerIp(ip) => {
                        if let Some(resp) = responder.as_deref_mut() {
                            resp.allow_peer_ip(*ip);
                        }
                    }
                    ServiceCommand::SetMediaActive(active) => {
                        if *active && !media_active {
                            media_active = true;
                            saved_media_peers = links
                                .iter()
                                .filter(|(_, s)| {
                                    s.mesh.as_ref().is_some_and(|m| m.synced)
                                        || s.outbound_mesh.is_some()
                                })
                                .map(|(&addr, _)| addr)
                                .collect();
                            if !saved_media_peers.is_empty() {
                                process_command(
                                    ServiceCommand::DisconnectMesh,
                                    socket,
                                    now,
                                    options,
                                    &mut inbox_dir,
                                    &mut require_approval,
                                    &mut links,
                                    &mut trust_state,
                                    &mut notif_state,
                                    clipboard.as_deref_mut(),
                                    on_event,
                                );
                            }
                        } else if !*active && media_active {
                            media_active = false;
                            let peers = std::mem::take(&mut saved_media_peers);
                            for peer in peers {
                                if let Some(resp) = responder.as_deref_mut() {
                                    resp.allow_peer_ip(peer.ip());
                                }
                                process_command(
                                    ServiceCommand::ConnectMesh(peer),
                                    socket,
                                    now,
                                    options,
                                    &mut inbox_dir,
                                    &mut require_approval,
                                    &mut links,
                                    &mut trust_state,
                                    &mut notif_state,
                                    clipboard.as_deref_mut(),
                                    on_event,
                                );
                            }
                        }
                        continue;
                    }
                    _ => {}
                }
                process_command(
                    cmd,
                    socket,
                    now,
                    options,
                    &mut inbox_dir,
                    &mut require_approval,
                    &mut links,
                    &mut trust_state,
                    &mut notif_state,
                    clipboard.as_deref_mut(),
                    on_event,
                );
            }
        }
        #[cfg(windows)]
        let win_clip_triggered = win_clip_dirty.swap(false, Ordering::AcqRel);
        #[cfg(not(windows))]
        let win_clip_triggered = false;
        let should_poll_clip = !options.external_clipboard
            && if win_clip_event_driven {
                win_clip_triggered
            } else {
                last_clip_poll.elapsed() >= CLIPBOARD_POLL_INTERVAL
            };
        let clip_pkt = if should_poll_clip {
            last_clip_poll = Instant::now();
            let any_clip_ready = links.values().any(|session| {
                session.mesh.as_ref().is_some_and(|m| m.synced)
                    || session.channel_sockets.iter().any(|ch| {
                        ch.service_kind == ServiceKind::Clipboard
                            && ch.negotiated
                            && ch.remote.is_some()
                    })
            });
            if any_clip_ready && let Some(bridge) = clipboard.as_deref_mut() {
                match bridge.poll_local() {
                    Ok(Some(pkt)) => {
                        last_clip_poll_err = None;
                        Some(pkt)
                    }
                    Ok(None) => {
                        last_clip_poll_err = None;
                        None
                    }
                    Err(error) => {
                        let msg = error.to_string();
                        if last_clip_poll_err.as_deref() != Some(msg.as_str()) {
                            emit_diagnostic(
                                on_event,
                                format!("<- failed to read local clipboard: {msg}"),
                            );
                            last_clip_poll_err = Some(msg);
                        }
                        None
                    }
                }
            } else {
                None
            }
        } else {
            None
        };

        if notif_state.enabled
            && notif_state
                .next_subscribe_at
                .is_some_and(|due| Instant::now() >= due)
        {
            if notif_state.retry_attempts >= NOTIFY_MAX_RETRIES {
                notif_state.next_subscribe_at = None;
                notif_state.state = NotificationSyncState::Error {
                    message: "订阅超时，请确认手机授权后重新开启通知同步".to_owned(),
                };
                notif_state.emit_state("", on_event);
                continue;
            }
            if let Some(message) = notif_state.config_error.clone() {
                notif_state.next_subscribe_at = None;
                notif_state.state = NotificationSyncState::Error { message };
                notif_state.emit_state("", on_event);
                continue;
            }
            let mut sent_peer = None;
            let mut pending = false;
            let mut missing_apps = false;
            let mut send_failed = false;
            for session in links.values_mut() {
                let Some(mesh) = session
                    .mesh
                    .as_mut()
                    .filter(|m| m.synced && m.account_peer.is_some())
                else {
                    continue;
                };
                if mesh.subscription.packages.is_empty() {
                    let rx = mesh.app_query.get_or_insert_with(|| {
                        app_query(options, session.remote, &notif_state.config)
                    });
                    match rx.try_recv() {
                        Err(std::sync::mpsc::TryRecvError::Empty) => {
                            pending = true;
                            continue;
                        }
                        result => {
                            mesh.app_query = None;
                            mesh.subscription.packages = result.unwrap_or_default();
                            if mesh.subscription.packages.is_empty() {
                                missing_apps = true;
                                continue;
                            }
                        }
                    }
                }
                if mesh.subscription.current().is_empty() {
                    continue;
                }
                let sub_payload = encode_subscribe_request(mesh.subscription.current());
                match session.send_notification_topic(socket, now, options.identity, &sub_payload) {
                    Ok(()) => {
                        sent_peer = Some(session.peer_did.clone());
                        println!(
                            "-> mesh 00150323 sent notifi_trans sub to {}",
                            session.peer_did
                        );
                    }
                    Err(error) => {
                        send_failed = true;
                        eprintln!(
                            "-> mesh 00150323 failed to send notifi_trans sub to {}: {error}",
                            session.peer_did
                        );
                    }
                }
            }
            if let Some(peer_did) = sent_peer {
                notif_state.retry_attempts = notif_state.retry_attempts.saturating_add(1);
                if !matches!(
                    notif_state.state,
                    NotificationSyncState::AwaitingPhonePermission
                        | NotificationSyncState::Active { .. }
                ) {
                    notif_state.state = NotificationSyncState::Subscribing;
                    notif_state.emit_state(&peer_did, on_event);
                }
                notif_state.next_subscribe_at = Some(Instant::now() + NOTIFY_RETRY_INTERVAL);
            } else if pending {
                notif_state.next_subscribe_at = Some(Instant::now() + Duration::from_millis(100));
            } else if missing_apps {
                notif_state.next_subscribe_at = None;
                notif_state.state = NotificationSyncState::Error {
                    message: "订阅名单为空，请在 notification-apps.json 中启用至少一个应用"
                        .to_owned(),
                };
                notif_state.emit_state("", on_event);
            } else if send_failed {
                // A transient send error previously cleared next_subscribe_at
                // and left the UI on "subscribing" forever until a new mesh
                // sync happened. Keep retrying within the normal bound.
                notif_state.retry_attempts = notif_state.retry_attempts.saturating_add(1);
                notif_state.next_subscribe_at = Some(Instant::now() + NOTIFY_RETRY_INTERVAL);
            } else if !matches!(notif_state.state, NotificationSyncState::Active { .. }) {
                notif_state.next_subscribe_at = None;
                notif_state.state = NotificationSyncState::WaitingMesh;
                notif_state.emit_state("", on_event);
            }
        }

        let mut expired = Vec::new();
        for (&remote, session) in &mut links {
            if let Err(error) = session.flush_pending_mesh_sync(
                socket,
                now,
                options.name,
                options.identity_bundle.as_ref(),
                &mut notif_state,
                on_event,
            ) {
                eprintln!("-> failed to send deferred mesh SyncFrame to {remote}: {error}");
            }
            let active_file_only_link = session.mesh.is_none()
                && session.outbound_mesh.is_none()
                && session.channel_sockets.iter().any(|ch| {
                    ch.service_kind == ServiceKind::FileTransfer
                        && !ch.active_transfer_streams.is_empty()
                });
            if session.keepalive_enabled
                && !active_file_only_link
                && session.last_ping.elapsed() >= MESH_KEEPALIVE_INTERVAL
            {
                let own = session.endpoint.take_counter();
                let ping = Endpoint::keepalive_envelope(&Endpoint::build_ping(own));
                if let Ok(dgrams) = session.endpoint.send_datagrams(&ping, now) {
                    let _ = send(socket, session.remote, dgrams);
                }
                session.last_ping = Instant::now();
            }
            let channel_active = session.poll_channel_socket(
                now,
                &mut trust_state,
                clipboard.as_deref_mut(),
                on_event,
            );
            if channel_active {
                session.last_seen = Instant::now();
            }
            for ch in &mut session.channel_sockets {
                if !ch.received_files.is_empty() {
                    if let Some(cb) = on_event {
                        for file in &ch.received_files {
                            let filename = file
                                .path
                                .file_name()
                                .and_then(|n| n.to_str())
                                .unwrap_or("file")
                                .to_owned();
                            cb(crate::NativeEvent::FileReceived {
                                stream_id: file.stream_id,
                                path: file.path.display().to_string(),
                                filename,
                                bytes: file.bytes,
                                sha256_hex: hex_digest(&file.sha256),
                            });
                        }
                    }
                    summary.saved_total += ch.received_files.len();
                    ch.received_files.clear();
                }
            }
            if let Some(pkt) = &clip_pkt {
                session.broadcast_clip_packet(socket, now, pkt, on_event);
            }
            let idle_limit = if session.keepalive_enabled {
                MESH_IDLE_TIMEOUT
            } else {
                IDLE_TIMEOUT
            };
            if session.last_seen.elapsed() >= idle_limit || session.flush(socket, started).is_err()
            {
                expired.push(remote);
            }
        }
        for remote in expired {
            if let Some(removed) = links.remove(&remote) {
                // A 60 s temporary file/probe link may expire while a separate
                // synced clipboard Mesh is perfectly healthy. Only the last
                // synced Mesh going away may clear the host's global state.
                if !has_synced_mesh(&links) {
                    if let Some(cb) = on_event {
                        cb(crate::NativeEvent::PeerDisconnected {
                            peer_did: removed.peer_did,
                        });
                    }
                    if notif_state.enabled {
                        notif_state.state = NotificationSyncState::WaitingMesh;
                        notif_state.next_subscribe_at = None;
                        notif_state.emit_state("", on_event);
                    }
                }
            }
        }

        let has_active_work = links.values().any(|session| {
            session.channel_sockets.iter().any(|ch| {
                !ch.negotiated
                    || ch.pending_handshake_at.is_some()
                    || ch.endpoint.has_pending_work()
                    || !ch.active_transfer_streams.is_empty()
                    || ch.express_server.is_some()
                    || !ch.received_files.is_empty()
                    || !ch.hardware_inbox.is_empty()
                    || !ch.synergy_events.is_empty()
                    || !ch.synergy_incoming.is_empty()
            }) || !matches!(session.offer, OfferStage::Idle)
                || session.outbound_mesh.is_some()
                || session
                    .mesh
                    .as_ref()
                    .is_some_and(|mesh| mesh.pending_sync.is_some())
                || session.endpoint.has_pending_work()
        });
        let any_clip_ready_now = links.values().any(|session| {
            session.mesh.as_ref().is_some_and(|m| m.synced)
                || session.channel_sockets.iter().any(|ch| {
                    ch.service_kind == ServiceKind::Clipboard
                        && ch.negotiated
                        && ch.remote.is_some()
                })
        });
        let clip_poll_remaining = if !options.external_clipboard
            && !win_clip_event_driven
            && any_clip_ready_now
            && clipboard
                .as_deref()
                .is_some_and(|b| b.pasteboard().needs_polling())
        {
            Some(CLIPBOARD_POLL_INTERVAL.saturating_sub(last_clip_poll.elapsed()))
        } else {
            None
        };
        let duration_remaining = options
            .duration
            .map(|limit| limit.saturating_sub(started.elapsed()));
        let mdns_remaining = responder.as_deref().and_then(Responder::next_announce_in);
        let notif_remaining = notif_state
            .next_subscribe_at
            .filter(|_| notif_state.enabled)
            .map(|due| due.saturating_duration_since(Instant::now()));
        let link_remaining = links.values().fold(None::<Duration>, |acc, session| {
            let idle_limit = if session.keepalive_enabled {
                MESH_IDLE_TIMEOUT
            } else {
                IDLE_TIMEOUT
            };
            let idle_rem = idle_limit.saturating_sub(session.last_seen.elapsed());
            let mut best = acc.map_or(idle_rem, |cur| cur.min(idle_rem));
            if session.keepalive_enabled {
                let active_file_only_link = session.mesh.is_none()
                    && session.outbound_mesh.is_none()
                    && session.channel_sockets.iter().any(|ch| {
                        ch.service_kind == ServiceKind::FileTransfer
                            && !ch.active_transfer_streams.is_empty()
                    });
                if !active_file_only_link {
                    let ping_rem =
                        MESH_KEEPALIVE_INTERVAL.saturating_sub(session.last_ping.elapsed());
                    best = best.min(ping_rem);
                }
            }
            Some(best)
        });
        let wait_deadline = compute_next_wake_deadline(
            has_active_work,
            duration_remaining,
            mdns_remaining,
            notif_remaining,
            clip_poll_remaining,
            link_remaining,
        );

        let mut wait_sockets: Vec<&UdpSocket> = Vec::with_capacity(
            2 + links
                .values()
                .map(|session| session.channel_sockets.len())
                .sum::<usize>(),
        );
        wait_sockets.push(socket);
        if let Some(resp) = responder.as_deref() {
            wait_sockets.push(resp.udp_socket());
        }
        for session in links.values() {
            for ch in &session.channel_sockets {
                if wait_sockets.len() >= 64 {
                    break;
                }
                wait_sockets.push(&ch.socket);
            }
            if wait_sockets.len() >= 64 {
                break;
            }
        }
        let wait_mask =
            crate::socket_wait::wait_readable_mask(&wait_sockets, wait_deadline).unwrap_or(0);
        if wait_mask & 0b01 == 0 {
            continue;
        }

        let (length, from) = match socket.recv_from(&mut buffer) {
            Ok(packet) => packet,
            Err(error) => {
                // A single peer/network hiccup must never terminate a
                // long-lived receiver. In particular Windows reports a queued
                // ICMP port-unreachable as WSAECONNRESET (10054) on the next
                // recv_from of a UDP socket after sending to a retired peer.
                if !crate::udp_recv_error_is_benign(&error) {
                    eprintln!("<- UDP receive error (receiver keeps listening): {error}");
                    // Avoid spinning on a persistent socket failure.
                    std::thread::sleep(Duration::from_millis(50));
                }
                continue;
            }
        };
        if length <= 1 && from.ip().is_loopback() {
            continue;
        }
        if options.phone.is_some_and(|phone| from.ip() != phone) {
            continue;
        }
        let datagram = &buffer[..length];
        let now = super::link_tick(started);

        if let Some((mut endpoint, hello)) = incoming_hello(datagram, now) {
            let same_account = options.identity_bundle.as_ref().is_some_and(|bundle| {
                hello
                    .device
                    .account_hash
                    .eq_ignore_ascii_case(&bundle.uid_hash_hex)
            });
            if !options.discoverable_by_everyone && !same_account {
                let message = format!(
                    "<- ignored non-same-account hello from {from} (id {}, account {}, visibility same-account-only)",
                    hello.device.device_id, hello.device.account_hash
                );
                println!("{message}");
                emit_diagnostic(on_event, message);
                continue;
            }
            if same_account && let Some(resp) = responder.as_deref_mut() {
                resp.allow_peer_ip(from.ip());
            }
            summary.greeted += 1;
            println!(
                "<- phone initiated hello from {from} (id {}, account {})",
                hello.device.device_id, hello.device.account_hash
            );
            let account_hash = options
                .identity_bundle
                .as_ref()
                .map_or("0000", |b| b.uid_hash_hex.as_str());
            let duplicate_recent_hello = links.get(&from).is_some_and(|existing| {
                existing
                    .peer_did
                    .eq_ignore_ascii_case(&hello.device.device_id)
                    && existing.last_seen.elapsed() < Duration::from_secs(5)
            });
            if !duplicate_recent_hello {
                let local_ifaces = mc_discovery::socket::local_ipv4_interfaces();
                if let Some(warning) = cross_subnet_warning(from.ip(), &local_ifaces) {
                    emit_diagnostic(on_event, warning);
                }
                if let Some(cb) = on_event {
                    cb(crate::NativeEvent::PeerConnected {
                        peer_did: hello.device.device_id.clone(),
                        peer_addr: from.to_string(),
                        same_account,
                        device_type: u8::try_from(hello.device.device_type)
                            .ok()
                            .filter(|&dt| dt != 0),
                    });
                }
            }
            let response = HelloRole::Responder.build_for_bundle(
                options.identity,
                options.name,
                account_hash,
                options.identity_bundle.as_ref(),
            );
            let response_datagrams = match endpoint.send_datagrams(&response.to_bytes(), now) {
                Ok(datagrams) => datagrams,
                Err(error) => {
                    eprintln!("<- failed to build hello response for {from}: {error}");
                    continue;
                }
            };
            if let Err(error) = send(socket, from, response_datagrams) {
                // The phone retries its Hello; never let one unreachable peer
                // stop the receiver for every other device.
                eprintln!("<- failed to send hello response to {from}: {error}");
                continue;
            }
            if links.len() >= MAX_CONCURRENT_LINKS
                && !links.contains_key(&from)
                && let Some(oldest) = links
                    .iter()
                    .min_by_key(|(_, link)| link.last_seen)
                    .map(|(addr, _)| *addr)
            {
                links.remove(&oldest);
            }
            links.insert(
                from,
                Link {
                    endpoint,
                    remote: from,
                    peer_did: hello.device.device_id,
                    peer_account_hash: hello.device.account_hash,
                    last_seen: Instant::now(),
                    keepalive_enabled: same_account,
                    last_ping: Instant::now(),
                    offer: OfferStage::Idle,
                    outbound_mesh: None,
                    outbound_synergy: None,
                    next_local_seq: 1,
                    channel_sockets: Vec::new(),
                    mesh: None,
                    mesh_disconnected: false,
                },
            );
        } else if let Some(session) = links.get_mut(&from) {
            let messages = match session.endpoint.receive(datagram, now) {
                Ok(messages) => messages,
                Err(error) => {
                    eprintln!("<- ignored an invalid transport packet from {from}: {error}");
                    continue;
                }
            };
            let ctx = InboundContext {
                socket,
                now,
                local_name: options.name,
                offer_mode: options.offer_mode,
                inbox_dir: &inbox_dir,
                synergy_staging_dir: None,
                auto_accept: options.auto_accept,
                identity_bundle: options.identity_bundle.as_ref(),
                trust_state: &trust_state,
                on_event,
            };
            let mut message_error = None;
            for message in messages {
                match session.handle_message(
                    &message,
                    &ctx,
                    &mut notif_state,
                    clipboard.as_deref_mut(),
                ) {
                    Ok(handled) => summary.control += u32::from(handled),
                    Err(error) => {
                        message_error = Some(error);
                        break;
                    }
                }
            }
            for ch in &mut session.channel_sockets {
                if ch.service_kind == ServiceKind::FileTransfer {
                    ch.set_require_approval(require_approval);
                }
            }
            if let Some(error) = message_error {
                // A send/protocol error belongs to this peer link, not to the
                // receiver. Drop the link (the UI can reconnect it) and keep
                // serving every other device.
                eprintln!("<- dropping link from {from} after message error: {error}");
                let peer_did = session.peer_did.clone();
                links.remove(&from);
                if !has_synced_mesh(&links) {
                    if let Some(cb) = on_event {
                        cb(crate::NativeEvent::PeerDisconnected { peer_did });
                    }
                    if notif_state.enabled {
                        notif_state.state = NotificationSyncState::WaitingMesh;
                        notif_state.next_subscribe_at = None;
                        notif_state.emit_state("", on_event);
                    }
                }
                continue;
            }
            let mesh_disconnected = std::mem::take(&mut session.mesh_disconnected);
            let disconnected_peer_did = session.peer_did.clone();
            session.last_seen = Instant::now();
            let _ = session.flush(socket, started);
            if mesh_disconnected {
                // A logical disconnect applies to one logical connection only.
                // Other file-transfer primaries can expire (or be closed) while
                // a clipboard Mesh is healthy; never clear the host's global
                // mesh state while another synced Mesh is still alive.
                let other_mesh_active = has_synced_mesh_elsewhere(&links, from);
                if !other_mesh_active {
                    if let Some(cb) = on_event {
                        cb(crate::NativeEvent::PeerDisconnected {
                            peer_did: disconnected_peer_did,
                        });
                    }
                    if notif_state.enabled {
                        notif_state.state = NotificationSyncState::WaitingMesh;
                        notif_state.next_subscribe_at = None;
                        notif_state.emit_state("", on_event);
                    }
                }
            }
        }
    }
    Ok(summary)
}

