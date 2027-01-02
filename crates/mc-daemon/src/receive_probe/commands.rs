#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
fn process_command<P: Pasteboard>(
    cmd: ServiceCommand,
    socket: &UdpSocket,
    now: u32,
    options: &ReceiveOptions<'_>,
    inbox_dir: &mut PathBuf,
    require_approval: &mut bool,
    links: &mut HashMap<SocketAddr, Link>,
    trust_state: &mut TrustRuntimeState,
    notif_state: &mut NotificationRuntimeState,
    clipboard: Option<&mut ClipboardBridge<P>>,
    on_event: Option<&dyn Fn(crate::NativeEvent)>,
) {
    match cmd {
        ServiceCommand::ConnectMesh(peer) => {
            let Some(bundle) = options.identity_bundle.as_ref() else {
                if let Some(cb) = on_event {
                    cb(crate::NativeEvent::ClipboardFailed {
                        error: "同账号剪贴板同步需要先完成小米账号登录与证书签发".to_owned(),
                    });
                }
                return;
            };
            if let Some(existing) = links.get_mut(&peer) {
                existing.keepalive_enabled = true;
                if let Some(mesh) = &existing.mesh {
                    if mesh.synced {
                        if let Some(cb) = on_event {
                            cb(crate::NativeEvent::MeshSynced {
                                peer_did: existing.peer_did.clone(),
                            });
                        }
                        if notif_state.enabled
                            && !matches!(notif_state.state, NotificationSyncState::Active { .. })
                        {
                            notif_state.schedule_subscribe(NOTIFY_INITIAL_SUBSCRIBE_DELAY);
                        }
                        return;
                    }
                    if mesh.pending_sync.is_some() {
                        // Offline-to-SyncFrame delay is already armed; avoid
                        // replacing the link with a redundant Hello.
                        return;
                    }
                }
            }
            let mut endpoint = Endpoint::new();
            let hello = HelloRole::Initiator.build_for_bundle(
                options.identity,
                options.name,
                &bundle.uid_hash_hex,
                Some(bundle),
            );
            match endpoint
                .send_datagrams(&hello.to_bytes(), now)
                .map_err(|e| e.to_string())
                .and_then(|dgrams| send(socket, peer, dgrams).map_err(|e| e.to_string()))
            {
                Ok(()) => {
                    println!(
                        "-> hello to {peer} ({}, account {}) on shared UDP socket",
                        options.name, bundle.uid_hash_hex
                    );
                    links.insert(
                        peer,
                        Link {
                            endpoint,
                            remote: peer,
                            peer_did: String::new(),
                            peer_account_hash: bundle.uid_hash_hex.clone(),
                            last_seen: Instant::now(),
                            keepalive_enabled: true,
                            last_ping: Instant::now(),
                            offer: OfferStage::Idle,
                            outbound_mesh: Some(OutboundMeshStage::Hello),
                            outbound_synergy: None,
                            next_local_seq: 1,
                            channel_sockets: Vec::new(),
                            mesh: None,
                            mesh_disconnected: false,
                        },
                    );
                }
                Err(error) => {
                    if let Some(cb) = on_event {
                        cb(crate::NativeEvent::ClipboardFailed {
                            error: format!("发起 00150323 剪贴板握手失败: {error}"),
                        });
                    }
                }
            }
        }
        ServiceCommand::DisconnectMesh => {
            if let Some(bundle) = options.identity_bundle.as_ref() {
                for session in links.values_mut() {
                    let inbound: Vec<(u64, u64, u64)> = session
                        .channel_sockets
                        .iter()
                        .filter(|ch| {
                            ch.service_kind != ServiceKind::FileTransfer && ch.logical_tx != 0
                        })
                        .map(|ch| (ch.logical_tx, ch.local_seq, ch.peer_seq))
                        .collect();
                    for (ch_tx, ch_local, ch_peer) in inbound {
                        let frame =
                            mc_proto::announce::build_disconnect_with_seq(ch_tx, ch_local, ch_peer);
                        if let Ok(dgrams) = session.endpoint.send_datagrams(&frame, now) {
                            let _ = send(socket, session.remote, dgrams);
                        }
                    }
                    let mesh_ids = session
                        .mesh
                        .as_ref()
                        .filter(|m| m.synced && m.account_peer.is_some())
                        .map(|m| (m.tx, m.local_seq, u64::from(m.peer_seq)));
                    if mesh_ids.is_some() {
                        let _ = session.send_mesh_offline_notify(socket, now, options.name, bundle);
                    }
                    if let Some((mesh_tx, mesh_local, mesh_peer)) = mesh_ids
                        && mesh_tx != 0
                    {
                        let frame = mc_proto::announce::build_disconnect_with_seq(
                            mesh_tx, mesh_local, mesh_peer,
                        );
                        if let Ok(dgrams) = session.endpoint.send_datagrams(&frame, now) {
                            let _ = send(socket, session.remote, dgrams);
                        }
                    }
                }
            }
            if notif_state.enabled {
                notif_state.state = NotificationSyncState::WaitingMesh;
                notif_state.next_subscribe_at = None;
                notif_state.emit_state("", on_event);
            }
            links.retain(|_, session| {
                session.keepalive_enabled = false;
                session.outbound_mesh = None;
                session.mesh = None;
                session
                    .channel_sockets
                    .retain(|ch| ch.service_kind == ServiceKind::FileTransfer);
                !session.channel_sockets.is_empty()
            });
        }
        ServiceCommand::PushClipboardText(text) => {
            if let Some(bridge) = clipboard
                && let Some(pkt) = bridge.push_local_text(&text)
            {
                for session in links.values_mut() {
                    session.broadcast_clip_packet(socket, now, &pkt, on_event);
                }
            }
        }
        ServiceCommand::PushClipboardImage { mime, bytes } => {
            if let Some(bridge) = clipboard
                && let Some(pkt) = bridge.push_local_image(&mime, &bytes)
            {
                for session in links.values_mut() {
                    session.broadcast_clip_packet(socket, now, &pkt, on_event);
                }
            }
        }
        ServiceCommand::UpdateTrustCapability {
            rsa_pub_pkcs1_hex,
            touch_id_available,
        } => {
            apply_trust_capability(
                links.values_mut(),
                trust_state,
                rsa_pub_pkcs1_hex.as_deref(),
                touch_id_available,
            );
        }
        ServiceCommand::SubmitTrustResponse {
            request_id,
            ok,
            data_hex,
            error_code,
        } => {
            let _ = apply_submit_trust_response(
                links.iter_mut(),
                trust_state,
                now,
                request_id,
                ok,
                &data_hex,
                error_code,
            );
        }
        ServiceCommand::SetNotificationSync { enabled } => {
            notif_state.enabled = enabled;
            if enabled {
                if let Err(message) = notif_state.reload_config() {
                    notif_state.state = NotificationSyncState::Error { message };
                    notif_state.next_subscribe_at = None;
                    notif_state.emit_state("", on_event);
                    return;
                }
                let mut any_synced = false;
                let mut peer_did = String::new();
                for session in links.values_mut() {
                    if let Some(mesh) = session.mesh.as_mut() {
                        mesh.notifications_denied = false;
                        mesh.app_query = None;
                        mesh.subscription = Subscription::default();
                        mesh.reactive_unsub_sent.clear();
                    }
                    if session
                        .mesh
                        .as_ref()
                        .is_some_and(|m| m.synced && m.account_peer.is_some())
                    {
                        any_synced = true;
                        peer_did.clone_from(&session.peer_did);
                        if let Some(bundle) = options.identity_bundle.as_ref() {
                            let _ = session.send_mesh_sync_update(
                                socket,
                                now,
                                options.name,
                                bundle,
                                true,
                            );
                        }
                    }
                }
                if any_synced {
                    notif_state.state = NotificationSyncState::Subscribing;
                    notif_state.schedule_subscribe(NOTIFY_INITIAL_SUBSCRIBE_DELAY);
                    notif_state.emit_state(&peer_did, on_event);
                } else {
                    notif_state.state = NotificationSyncState::WaitingMesh;
                    notif_state.next_subscribe_at = None;
                    notif_state.emit_state("", on_event);
                }
            } else {
                for session in links.values_mut() {
                    if session
                        .mesh
                        .as_ref()
                        .is_some_and(|m| m.synced && m.account_peer.is_some())
                    {
                        let mesh = session.mesh.as_mut().unwrap();
                        mesh.app_query = None;
                        mesh.reactive_unsub_sent.clear();
                        let subscription = std::mem::take(&mut mesh.subscription);
                        let packages_to_unsub = if subscription.packages.is_empty() {
                            notif_state.config.enabled_packages()
                        } else {
                            subscription.packages
                        };
                        for batch in packages_to_unsub.chunks(NOTIFICATION_BATCH) {
                            let unsub = encode_unsubscribe_request(batch);
                            let _ = session.send_notification_topic(
                                socket,
                                now,
                                options.identity,
                                &unsub,
                            );
                        }
                        if let Some(bundle) = options.identity_bundle.as_ref() {
                            let _ = session.send_mesh_sync_update(
                                socket,
                                now,
                                options.name,
                                bundle,
                                false,
                            );
                        }
                    }
                }
                notif_state.state = NotificationSyncState::Disabled;
                notif_state.next_subscribe_at = None;
                notif_state.retry_attempts = 0;
                notif_state.emit_state("", on_event);
            }
        }
        ServiceCommand::ReloadNotificationConfig => {
            if let Err(message) = notif_state.reload_config() {
                if notif_state.enabled {
                    notif_state.state = NotificationSyncState::Error { message };
                    notif_state.next_subscribe_at = None;
                    notif_state.emit_state("", on_event);
                }
                return;
            }
            if !notif_state.enabled {
                return;
            }
            let next_enabled = notif_state.config.enabled_packages();
            let mut any_synced = false;
            let mut peer_did = String::new();
            for session in links.values_mut() {
                if session
                    .mesh
                    .as_ref()
                    .is_some_and(|m| m.synced && m.account_peer.is_some())
                {
                    any_synced = true;
                    peer_did.clone_from(&session.peer_did);
                    let removed: Vec<String> = {
                        let mesh = session.mesh.as_mut().unwrap();
                        mesh.app_query = None;
                        mesh.notifications_denied = false;
                        mesh.reactive_unsub_sent.clear();
                        let previous = std::mem::take(&mut mesh.subscription);
                        if notif_state.config.include_recent_apps {
                            Vec::new()
                        } else {
                            previous
                                .packages
                                .into_iter()
                                .filter(|pkg| !next_enabled.contains(pkg))
                                .collect()
                        }
                    };
                    for batch in removed.chunks(NOTIFICATION_BATCH) {
                        let unsub = encode_unsubscribe_request(batch);
                        let _ =
                            session.send_notification_topic(socket, now, options.identity, &unsub);
                    }
                    if next_enabled.is_empty() && !notif_state.config.include_recent_apps {
                        let query = encode_query_request();
                        let _ =
                            session.send_notification_topic(socket, now, options.identity, &query);
                    }
                } else if let Some(mesh) = session.mesh.as_mut() {
                    mesh.app_query = None;
                    mesh.notifications_denied = false;
                    mesh.subscription = Subscription::default();
                    mesh.reactive_unsub_sent.clear();
                }
            }
            if any_synced {
                notif_state.state = NotificationSyncState::Subscribing;
                notif_state.schedule_subscribe(Duration::from_millis(100));
                notif_state.emit_state(&peer_did, on_event);
            }
        }
        ServiceCommand::SetInboxDir(next_dir) => {
            inbox_dir.clone_from(&next_dir);
            for session in links.values_mut() {
                for ch in &mut session.channel_sockets {
                    if ch.service_kind == ServiceKind::FileTransfer {
                        ch.inbox_dir.clone_from(&next_dir);
                        if let Some(server) = &mut ch.express_server {
                            server.set_inbox_dir(next_dir.clone());
                        }
                    }
                }
            }
        }
        ServiceCommand::SetTransferApproval {
            require_approval: next,
        } => {
            *require_approval = next;
            for session in links.values_mut() {
                for ch in &mut session.channel_sockets {
                    if ch.service_kind == ServiceKind::FileTransfer {
                        ch.set_require_approval(next);
                    }
                }
            }
        }
        ServiceCommand::RespondFileOffer { offer_id, accept } => {
            for session in links.values_mut() {
                for ch in &mut session.channel_sockets {
                    if ch
                        .pending_file_offer
                        .as_ref()
                        .is_some_and(|pending| pending.offer_id == offer_id)
                    {
                        if let Err(error) = ch.respond_pending_file_offer(now, accept) {
                            eprintln!("-> failed to respond to file offer {offer_id}: {error}");
                        }
                        return;
                    }
                }
            }
        }
        ServiceCommand::AllowPeerIp(_) | ServiceCommand::SetMediaActive(_) => {
            // Handled directly in `run_receiver` so it can coordinate with the
            // mDNS responder and remember active media state for auto-resume.
        }
    }
}

fn apply_trust_capability<'a>(
    links: impl Iterator<Item = &'a mut Link>,
    trust_state: &mut TrustRuntimeState,
    rsa_pub_pkcs1_hex: Option<&str>,
    touch_id_available: bool,
) {
    let decoded = rsa_pub_pkcs1_hex
        .filter(|s| !s.is_empty())
        .and_then(|hex| hex_to_bytes(hex).ok());
    trust_state.rsa_pub_pkcs1.clone_from(&decoded);
    trust_state.touch_id_available = touch_id_available;
    for session in links {
        for ch in &mut session.channel_sockets {
            if let Some(ts) = &mut ch.trust_session {
                ts.update_capability(decoded.clone(), touch_id_available);
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn apply_submit_trust_response<'a>(
    mut links: impl Iterator<Item = (&'a SocketAddr, &'a mut Link)>,
    trust_state: &mut TrustRuntimeState,
    now: u32,
    request_id: u64,
    ok: bool,
    data_hex: &str,
    error_code: i32,
) -> bool {
    let Some(pending) = trust_state.pending.remove(&request_id) else {
        eprintln!("<- MiTrustService SubmitTrustResponse request_id={request_id} not found");
        return false;
    };
    let Some((_, session)) = links.find(|(addr, _)| **addr == pending.link_remote) else {
        return false;
    };
    let Some(ch) = session
        .channel_sockets
        .iter_mut()
        .find(|c| c.socket.local_addr().ok().map(|a| a.port()) == Some(pending.channel_port))
    else {
        return false;
    };
    let (Some(peer), Some(ts)) = (ch.remote, ch.trust_session.as_mut()) else {
        return false;
    };
    let reply = if ok {
        match (pending.kind, hex_to_bytes(data_hex)) {
            (PendingTrustKind::Bind, Ok(pk)) => match ts.complete_bind(&pk) {
                Ok(json_reply) => {
                    trust_state.rsa_pub_pkcs1 = Some(pk);
                    json_reply
                }
                Err(err) => {
                    eprintln!("<- trust complete_bind failed: {err}");
                    TrustChannelSession::build_error_reply(EVENT_BIND_RESP, -1)
                }
            },
            (PendingTrustKind::Auth, Ok(sig)) => match ts.complete_auth(&sig) {
                Ok(json_reply) => json_reply,
                Err(err) => {
                    eprintln!("<- trust complete_auth failed: {err}");
                    TrustChannelSession::build_error_reply(EVENT_AUTH_RESP, -1)
                }
            },
            (kind, Err(err)) => {
                eprintln!("<- invalid host trust hex response: {err}");
                let ev = match kind {
                    PendingTrustKind::Bind => EVENT_BIND_RESP,
                    PendingTrustKind::Auth => EVENT_AUTH_RESP,
                };
                TrustChannelSession::build_error_reply(ev, -1)
            }
        }
    } else {
        ts.clear_pending();
        let ev = match pending.kind {
            PendingTrustKind::Bind => EVENT_BIND_RESP,
            PendingTrustKind::Auth => EVENT_AUTH_RESP,
        };
        TrustChannelSession::build_error_reply(ev, error_code)
    };
    if let Err(err) = ch.send_express_frame(peer, now, reply.as_bytes()) {
        eprintln!("-> failed to send MiTrustService response: {err}");
    } else {
        if let Ok(parsed) = serde_json::from_str::<serde_json::Value>(&reply)
            && let Some(ev) = parsed.get("event_name").and_then(serde_json::Value::as_i64)
        {
            println!("-> MiTrustService submitted reply event={ev} id={request_id} ok={ok}");
        }
        if let Ok(dgrams) = ch.endpoint.flush_datagrams(now) {
            let _ = send(&ch.socket, peer, dgrams);
        }
    }
    session.last_seen = Instant::now();
    true
}

// Resolves packages to subscribe to from the JSON config (and optionally merges
// phone recent apps without blocking KCP or clipboard polling).
fn query_notification_apps(
    options: &ReceiveOptions<'_>,
    peer: SocketAddr,
    config: &NotificationSubscriptionConfig,
) -> Receiver<Vec<String>> {
    let (tx, rx) = std::sync::mpsc::channel();
    if !config.include_recent_apps {
        let _ = tx.send(config.enabled_packages());
        return rx;
    }
    let config = config.clone();
    let opts = crate::native_mirror::MirrorOptions {
        identity: options.identity,
        name: options.name.to_owned(),
        peer,
        identity_bundle: options.identity_bundle.clone(),
        width: 0,
        height: 0,
        duration: None,
        trust_rsa_pub_pkcs1: None,
        touch_id_available: false,
        inbox_dir: None,
        on_file_received: None,
        sync_clipboard: false,
        external_clipboard: false,
    };
    std::thread::spawn(move || {
        let recent = crate::native_mirror::query_recent(&opts).unwrap_or_else(|err| {
            eprintln!("notification recent apps query failed: {err}");
            Vec::new()
        });
        let _ = tx.send(config.merged_packages(recent.into_iter().map(|app| app.package)));
    });
    rx
}

/// Core UDP receive loop shared by `run_with_stop`, `native-serve`, and loopback tests.
pub(crate) fn run_udp_loop_with_clipboard_and_events<P: Pasteboard>(
    socket: &UdpSocket,
    responder: Option<&mut Responder>,
    options: &ReceiveOptions<'_>,
    clipboard: Option<&mut ClipboardBridge<P>>,
    stop: &std::sync::atomic::AtomicBool,
    commands: Option<&Receiver<ServiceCommand>>,
    on_event: Option<&dyn Fn(crate::NativeEvent)>,
) -> Result<LoopSummary, Box<dyn std::error::Error>> {
    run_receiver(
        socket,
        responder,
        options,
        clipboard,
        stop,
        commands,
        on_event,
        &notification_config_path(),
        query_notification_apps,
    )
}

