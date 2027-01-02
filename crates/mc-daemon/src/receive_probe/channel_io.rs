impl ChannelSocket {
    #[allow(clippy::too_many_lines, clippy::too_many_arguments)]
    fn poll<P: Pasteboard>(
        &mut self,
        link_remote: SocketAddr,
        allowed_peer: IpAddr,
        peer_did: &str,
        now: u32,
        trust_state: &mut TrustRuntimeState,
        mut clipboard: Option<&mut ClipboardBridge<P>>,
        on_event: Option<&dyn Fn(crate::NativeEvent)>,
    ) -> Result<bool, Box<dyn std::error::Error>> {
        let mut activity = false;

        // 1. Send deferred Express TlvHandshake once the peer has installed SocketPacket.
        if let Some(peer) = self.remote
            && let Some(due) = self.pending_handshake_at
            && Instant::now() >= due
        {
            self.pending_handshake_at = None;
            let trans_key = generate_transfer_key()?;
            let server = ExpressDataServer::start("0.0.0.0:0", &trans_key, self.inbox_dir.clone())?;
            let data_port = server.port();
            let handshake =
                ExpressHandshake::server(data_port, trans_key, EXPRESS_DATA_CONNECTIONS);
            self.send_express_frame(peer, now, &handshake.encode())?;
            let msg = format!(
                "-> express handshake (TCP data port {data_port}, {EXPRESS_DATA_CONNECTIONS} connections, peer {peer})"
            );
            println!("{msg}");
            emit_diagnostic(on_event, msg);
            self.express_server = Some(server);
            activity = true;
        }

        // 2. Drain completed/failed TCP file streams and emit StreamRcvEnd.
        if let Some(peer) = self.remote {
            let mut events = Vec::new();
            if let Some(server) = &self.express_server {
                while let Some(event) = server.try_recv_event() {
                    events.push(event);
                }
                for msg in server.drain_diagnostics() {
                    emit_diagnostic(on_event, msg);
                }
            }
            for event in events {
                activity = true;
                match event {
                    StreamEvent::Progress {
                        stream_id,
                        filename,
                        received_bytes,
                        total_bytes,
                        bytes_per_sec,
                    } => {
                        if let Some(cb) = on_event {
                            cb(crate::NativeEvent::FileTransferProgress {
                                transfer_id: format!("rx-{stream_id}"),
                                direction: "receive".to_owned(),
                                filename,
                                transferred_bytes: received_bytes,
                                total_bytes,
                                bytes_per_sec,
                            });
                        }
                    }
                    StreamEvent::Completed {
                        stream_id,
                        path,
                        bytes,
                        sha256,
                    } => {
                        let manifest_index = self
                            .active_transfer_streams
                            .remove(&stream_id)
                            .flatten()
                            .or_else(|| {
                                self.completed_transfer_streams
                                    .get(&stream_id)
                                    .copied()
                                    .flatten()
                            });
                        self.completed_transfer_streams
                            .insert(stream_id, manifest_index);
                        let duplicate = manifest_index.is_some_and(|index| {
                            self.transfer_manifest.as_mut().is_some_and(|manifest| {
                                let was_saved = manifest.saved[index];
                                manifest.saved[index] = true;
                                was_saved
                            })
                        });
                        if duplicate {
                            match std::fs::remove_file(&path) {
                                Ok(()) => println!(
                                    "<= discarded duplicate retry {} for manifest entry {}",
                                    path.display(),
                                    manifest_index.unwrap_or_default()
                                ),
                                Err(error) => eprintln!(
                                    "<- failed to discard duplicate retry {}: {error}",
                                    path.display()
                                ),
                            }
                        } else {
                            println!(
                                "<= saved {} ({bytes} bytes, sha256 {})",
                                path.display(),
                                hex_digest(&sha256)
                            );
                        }
                        if let Some(index) = manifest_index {
                            let superseded: Vec<i32> = self
                                .active_transfer_streams
                                .iter()
                                .filter_map(|(&other_stream, other_index)| {
                                    (*other_index == Some(index)).then_some(other_stream)
                                })
                                .collect();
                            for other_stream in superseded {
                                self.active_transfer_streams.remove(&other_stream);
                                self.completed_transfer_streams
                                    .insert(other_stream, Some(index));
                                if let Some(server) = &self.express_server {
                                    let _ = server.cancel_receive(other_stream);
                                }
                                self.send_stream_rcv_end(peer, now, other_stream, 1)?;
                                println!(
                                    "-> superseded retry stream {other_stream} with saved manifest entry {index}"
                                );
                            }
                        }
                        self.send_stream_rcv_end(peer, now, stream_id, 1)?;
                        if !duplicate {
                            self.received_files.push(ReceivedFile {
                                stream_id,
                                path,
                                bytes,
                                sha256,
                            });
                        }
                    }
                    StreamEvent::Failed { stream_id, error } => {
                        self.active_transfer_streams.remove(&stream_id);
                        emit_diagnostic(
                            on_event,
                            format!("<- express stream {stream_id} failed: {error}"),
                        );
                        if let Some(cb) = on_event {
                            cb(crate::NativeEvent::FileReceiveFailed { stream_id, error });
                        }
                        self.send_stream_rcv_end(peer, now, stream_id, -1)?;
                    }
                }
            }
            // Flush KCP timers/retransmissions on every tick.
            send(&self.socket, peer, self.endpoint.flush_datagrams(now)?)?;
        }

        // 2. Drain all queued secondary UDP datagrams.
        let mut buffer = [0; 4096];
        loop {
            let (len, peer) = match self.socket.recv_from(&mut buffer) {
                Ok(packet) => packet,
                Err(error)
                    if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) =>
                {
                    break;
                }
                Err(error) if crate::udp_recv_error_is_benign(&error) => continue,
                Err(error) => return Err(error.into()),
            };
            if peer.ip() != allowed_peer || self.remote.is_some_and(|remote| peer != remote) {
                continue;
            }
            if self.remote.is_none() {
                let Ok((segment, _)) = Segment::parse(&buffer[..len]) else {
                    continue;
                };
                if segment.conv != CONV || segment.command != Command::Push || segment.sequence != 0
                {
                    continue;
                }
                let msg = format!("<- phone started KCP on the negotiated UDP port from {peer}");
                println!("{msg}");
                emit_diagnostic(on_event, msg);
                self.remote = Some(peer);
            }
            activity = true;
            let messages = self.endpoint.receive(&buffer[..len], now)?;
            send(&self.socket, peer, self.endpoint.flush_datagrams(now)?)?;
            for message in messages {
                self.handle_channel_message(
                    link_remote,
                    peer,
                    peer_did,
                    now,
                    &message.bytes,
                    trust_state,
                    clipboard.as_deref_mut(),
                    on_event,
                )?;
            }
        }
        Ok(activity)
    }

    #[allow(clippy::too_many_lines, clippy::too_many_arguments)]
    fn handle_channel_message<P: Pasteboard>(
        &mut self,
        link_remote: SocketAddr,
        peer: SocketAddr,
        peer_did: &str,
        now: u32,
        bytes: &[u8],
        trust_state: &mut TrustRuntimeState,
        clipboard: Option<&mut ClipboardBridge<P>>,
        on_event: Option<&dyn Fn(crate::NativeEvent)>,
    ) -> Result<(), Box<dyn std::error::Error>> {
        if !self.negotiated
            && let Some(negotiation) = SocketNegotiation::decode(bytes)
            && negotiation.target_channel == PROBE_CHANNEL_ID
        {
            self.negotiated = true;
            self.peer_mtu = usize::try_from(negotiation.mtu)
                .unwrap_or(65_280)
                .clamp(1024, 65_000);
            let msg = format!(
                "<- channel {} negotiation from {peer}, MTU {}, synchronous send {}",
                negotiation.target_channel, negotiation.mtu, negotiation.sync_send
            );
            println!("{msg}");
            emit_diagnostic(on_event, msg);
            let reply = SocketNegotiationResponse {
                channel_id: PROBE_CHANNEL_ID,
                mtu: DEFAULT_CHANNEL_MTU,
            }
            .encode();
            send(
                &self.socket,
                peer,
                self.endpoint.send_datagrams(&reply, now)?,
            )?;
            println!("-> channel negotiation response ({} bytes)", reply.len());

            if self.file_policy.accepts_express_handshake()
                && self.service_kind == ServiceKind::FileTransfer
            {
                // Give the peer's callback thread a brief window to install SetSocketPacket
                // before sending the first encrypted 81 04 Express handshake.
                self.pending_handshake_at = Some(Instant::now() + Duration::from_millis(60));
            }
            return Ok(());
        }

        // SocketPacket::Unpack / FragmentUtils::Assemble uses a single transport_key layer:
        // 81 04 for single-frame messages, 82 58 / 82 78 for fragmented messages.
        let channel_bytes = if bytes.get(..2) == Some(&[0x81, 0x04]) {
            match socket_crypto::open(&self.transport_key, bytes) {
                Ok(plaintext) => plaintext,
                Err(error) => {
                    eprintln!("<- failed to open 81 04 socket packet: {error}");
                    return Ok(());
                }
            }
        } else {
            let fragment = match socket_crypto::open_channel_fragment(&self.transport_key, bytes) {
                Ok(fragment) => fragment,
                Err(error) => {
                    let header = bytes.get(..4);
                    eprintln!(
                        "<- channel message, {} bytes, header {header:02x?}: {error}",
                        bytes.len()
                    );
                    return Ok(());
                }
            };
            let Some(assembled) = self.reassembler.push(fragment)? else {
                return Ok(());
            };
            assembled
        };
        let Some(payload) = ChannelPayload::decode(&channel_bytes) else {
            eprintln!(
                "<- unrecognized channel payload ({} bytes)",
                channel_bytes.len()
            );
            return Ok(());
        };
        match payload {
            ChannelPayload::Bytes(express_bytes) => {
                if self.service_kind == ServiceKind::TrustService {
                    self.handle_trust_payload(
                        link_remote,
                        peer,
                        peer_did,
                        now,
                        &express_bytes,
                        trust_state,
                        on_event,
                    )?;
                } else if self.service_kind == ServiceKind::CameraP2p {
                    // Phone uses `com.milink.service:cameraP2P` as an auxiliary peer-ready
                    // channel before starting the WFD RTSP video stream.
                } else if self.service_kind == ServiceKind::DistributedHardware {
                    if self.hardware_inbox.len() < 64 {
                        self.hardware_inbox.push_back(express_bytes);
                    }
                } else {
                    self.handle_express_control(peer, peer_did, now, &express_bytes, on_event)?;
                }
            }
            ChannelPayload::StreamEvent {
                send_id,
                event_type,
                meta,
            } => {
                if self.service_kind == ServiceKind::Synergy {
                    self.handle_synergy_stream_event(peer, now, send_id, event_type, meta)?;
                }
            }
            ChannelPayload::StreamData {
                send_id,
                offset,
                length,
                payload,
            } => {
                if self.service_kind == ServiceKind::Synergy {
                    self.handle_synergy_stream_data(peer, now, send_id, offset, length, &payload)?;
                }
            }
            ChannelPayload::Message {
                payload,
                message_type,
            } => {
                if self.service_kind == ServiceKind::TrustService {
                    self.handle_trust_payload(
                        link_remote,
                        peer,
                        peer_did,
                        now,
                        &payload,
                        trust_state,
                        on_event,
                    )?;
                } else if self.service_kind == ServiceKind::CameraP2p {
                    // Auxiliary cameraP2P message; media flows over WFD RTSP.
                } else if self.service_kind == ServiceKind::DistributedHardware {
                    if self.hardware_inbox.len() < 64 {
                        self.hardware_inbox.push_back(payload);
                    }
                } else if message_type == CLIP_MESSAGE_TYPE
                    && let Some(bridge) = clipboard
                {
                    match ClipPacket::decode(&payload) {
                        Ok(packet) => match bridge.apply_remote_packet(&packet) {
                            Ok(Some(text)) => {
                                if let Some(cb) = on_event {
                                    cb(crate::NativeEvent::ClipboardReceived {
                                        source_did: packet.source_did.clone(),
                                        preview: truncate_preview(&text, CLIPBOARD_PREVIEW_CHARS),
                                        char_count: text.chars().count(),
                                        text: text.clone(),
                                    });
                                }
                                println!(
                                    "<= clipboard synced from {} ({} chars)",
                                    packet.source_did,
                                    text.chars().count()
                                );
                            }
                            Ok(None) => {}
                            Err(mc_clipboard::sync::SyncError::Codec(
                                mc_clipboard::codec::CodecError::RequiresChannelPull,
                            )) => {
                                if let Ok(msg) =
                                    mc_clipboard::codec::BroadcastMessage::decode(
                                        &packet.base,
                                        &packet.extend,
                                    )
                                {
                                    let req = ClipChannelMessage::PullRequest {
                                        version: msg.version,
                                        mime_codes: msg.mime_codes,
                                    };
                                    let _ = self.send_clip_pull_message(peer, now, &req);
                                }
                            }
                            Err(error) => {
                                eprintln!("<- failed to apply remote clipboard: {error}");
                            }
                        },
                        Err(error) => {
                            eprintln!("<- invalid ClipPacket ({} bytes): {error}", payload.len());
                        }
                    }
                } else if message_type == CLIP_PULL_MESSAGE_TYPE
                    && let Some(bridge) = clipboard
                {
                    match ClipChannelMessage::decode(&payload) {
                        Ok(ClipChannelMessage::PullRequest { version, .. }) => {
                            let resp = bridge.serve_pull_request(version);
                            let _ = self.send_clip_pull_message(peer, now, &resp);
                        }
                        Ok(ClipChannelMessage::PullResponse { mime, data, .. }) => {
                            match bridge.apply_pulled_response(&mime, &data) {
                                Ok(Some(ClipboardItem::PlainText(text))) => {
                                    if let Some(cb) = on_event {
                                        cb(crate::NativeEvent::ClipboardReceived {
                                            source_did: peer_did.to_owned(),
                                            preview: truncate_preview(
                                                &text,
                                                CLIPBOARD_PREVIEW_CHARS,
                                            ),
                                            char_count: text.chars().count(),
                                            text,
                                        });
                                    }
                                }
                                Ok(Some(ClipboardItem::Html { html, .. })) => {
                                    if let Some(cb) = on_event {
                                        cb(crate::NativeEvent::ClipboardReceived {
                                            source_did: peer_did.to_owned(),
                                            preview: truncate_preview(
                                                &html,
                                                CLIPBOARD_PREVIEW_CHARS,
                                            ),
                                            char_count: html.chars().count(),
                                            text: html,
                                        });
                                    }
                                }
                                Ok(Some(ClipboardItem::Image { mime, bytes })) => {
                                    emit_diagnostic(
                                        on_event,
                                        format!(
                                            "<= clipboard image synced from {peer_did} ({mime}, {} bytes)",
                                            bytes.len()
                                        ),
                                    );
                                }
                                Ok(None) => {}
                                Err(error) => {
                                    eprintln!("<- failed to apply pulled clipboard item: {error}");
                                }
                            }
                        }
                        Ok(ClipChannelMessage::Error { version, message }) => {
                            eprintln!(
                                "<- clipboard pull error for seq={version} from {peer_did}: {message}"
                            );
                        }
                        Err(error) => {
                            eprintln!(
                                "<- invalid ClipChannelMessage ({} bytes): {error}",
                                payload.len()
                            );
                        }
                    }
                } else {
                    println!(
                        "<- channel message type={message_type}, {} bytes",
                        payload.len()
                    );
                }
            }
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn handle_trust_payload(
        &mut self,
        link_remote: SocketAddr,
        peer: SocketAddr,
        peer_did: &str,
        now: u32,
        bytes: &[u8],
        trust_state: &mut TrustRuntimeState,
        on_event: Option<&dyn Fn(crate::NativeEvent)>,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some(ts) = self.trust_session.as_mut() else {
            return Ok(());
        };
        let Ok(raw_text) = std::str::from_utf8(bytes) else {
            return Ok(());
        };
        let text = raw_text.trim_end_matches('\0');
        let channel_port = self.socket.local_addr().map_or(0, |a| a.port());
        if let Ok(parsed) = serde_json::from_str::<serde_json::Value>(text)
            && let Some(ev) = parsed.get("event_name").and_then(serde_json::Value::as_i64)
        {
            let ov = parsed
                .get("override_event_name")
                .and_then(serde_json::Value::as_i64);
            let keys: Vec<&str> = parsed
                .as_object()
                .map_or_default(|m| m.keys().map(String::as_str).collect());
            if let Some(err) = parsed.get("error_code").and_then(serde_json::Value::as_i64) {
                println!(
                    "<- MiTrustService event={ev} override={ov:?} error_code={err} keys={keys:?}"
                );
            } else {
                println!("<- MiTrustService event={ev} override={ov:?} keys={keys:?}");
            }
        }
        match ts.handle_incoming_json(text) {
            Ok(TrustStep::Reply { replies }) => {
                for reply in replies {
                    if let Ok(parsed) = serde_json::from_str::<serde_json::Value>(&reply)
                        && let Some(ev) =
                            parsed.get("event_name").and_then(serde_json::Value::as_i64)
                    {
                        println!("-> MiTrustService reply event={ev}");
                    }
                    self.send_express_frame(peer, now, reply.as_bytes())?;
                }
                send(&self.socket, peer, self.endpoint.flush_datagrams(now)?)?;
            }
            Ok(TrustStep::NeedBind { .. }) => {
                let request_id =
                    trust_state.alloc_request(link_remote, channel_port, PendingTrustKind::Bind);
                println!("-> MiTrustService queued TrustAuthRequest id={request_id} op=bind");
                if let Some(cb) = on_event {
                    cb(crate::NativeEvent::TrustAuthRequest {
                        request_id,
                        operation: "bind".to_owned(),
                        peer_did: peer_did.to_owned(),
                        payload_hex: String::new(),
                    });
                }
            }
            Ok(TrustStep::NeedTouchIdSign {
                immediate_replies,
                prefix_bytes,
            }) => {
                for reply in immediate_replies {
                    self.send_express_frame(peer, now, reply.as_bytes())?;
                }
                send(&self.socket, peer, self.endpoint.flush_datagrams(now)?)?;
                let request_id =
                    trust_state.alloc_request(link_remote, channel_port, PendingTrustKind::Auth);
                println!("-> MiTrustService queued TrustAuthRequest id={request_id} op=auth");
                if let Some(cb) = on_event {
                    cb(crate::NativeEvent::TrustAuthRequest {
                        request_id,
                        operation: "auth".to_owned(),
                        peer_did: peer_did.to_owned(),
                        payload_hex: bytes_to_hex_lower(&prefix_bytes),
                    });
                }
            }
            Ok(TrustStep::Cancelled) => {
                trust_state.pending.retain(|_, p| {
                    !(p.link_remote == link_remote && p.channel_port == channel_port)
                });
            }
            Err(err) => {
                eprintln!("<- MiTrustService payload error: {err}");
            }
        }
        Ok(())
    }

    #[allow(clippy::too_many_lines)]
    fn handle_express_control(
        &mut self,
        peer: SocketAddr,
        peer_did: &str,
        now: u32,
        bytes: &[u8],
        on_event: Option<&dyn Fn(crate::NativeEvent)>,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let frame = match ExpressFrame::decode(bytes) {
            Ok(frame) => frame,
            Err(error) => {
                eprintln!("<- invalid express control frame: {error}");
                return Ok(());
            }
        };
        match frame.selector {
            SELECTOR_BYTE_STREAM => {
                let chunk = ByteStreamChunk::decode(frame)?;
                if let Some((sn, assembled)) = self.byte_stream.push(&chunk)? {
                    self.handle_file_protocol(peer, peer_did, now, sn, &assembled, on_event)?;
                }
            }
            SELECTOR_STREAM_SND => {
                let send = StreamSend::decode(frame)?;
                let filename = if send.filename.is_empty() {
                    send.mime_type.as_str()
                } else {
                    send.filename.as_str()
                };
                let msg = format!(
                    "<- express stream {} ({:?}, {} bytes, mime {:?})",
                    send.stream_id, filename, send.content_length, send.mime_type
                );
                println!("{msg}");
                emit_diagnostic(on_event, msg);
                if self
                    .completed_transfer_streams
                    .contains_key(&send.stream_id)
                {
                    println!(
                        "<- duplicate completed express stream {}; re-acknowledging",
                        send.stream_id
                    );
                    self.send_stream_rcv_end(peer, now, send.stream_id, 1)?;
                    return Ok(());
                }
                let manifest_index = match self.transfer_manifest.as_ref() {
                    None => None,
                    Some(manifest) => match manifest.match_stream(&send) {
                        None => {
                            eprintln!(
                                "<- express stream {} metadata differs from the accepted manifest; continuing",
                                send.stream_id
                            );
                            None
                        }
                        Some(index) if manifest.saved[index] => {
                            // A sender retry after a lost StreamRcvEnd still
                            // expects the normal Begin -> data -> End exchange.
                            // Receive it through the normal path and discard
                            // the duplicate once its bytes are complete.
                            println!(
                                "<- retry express stream {} for already-saved manifest entry {index}; receiving duplicate",
                                send.stream_id
                            );
                            Some(index)
                        }
                        Some(index) => Some(index),
                    },
                };
                if let Some(&active_index) = self.active_transfer_streams.get(&send.stream_id) {
                    if let (Some(active_index), Some(index)) = (active_index, manifest_index)
                        && active_index != index
                    {
                        eprintln!(
                            "<- express stream {} reused for a different manifest entry",
                            send.stream_id
                        );
                        self.send_stream_rcv_end(peer, now, send.stream_id, -1)?;
                        return Ok(());
                    }
                    // Duplicate announcement of the stream we are already
                    // receiving: repeat RcvBegin idempotently.
                    self.send_stream_rcv_begin(peer, now, send.stream_id, 2)?;
                    return Ok(());
                }
                if let Some(server) = &self.express_server {
                    let expected_bytes = u64::try_from(send.content_length).unwrap_or(0);
                    if let Err(error) =
                        server.start_receive_with_size(send.stream_id, filename, expected_bytes)
                    {
                        eprintln!(
                            "<- failed to start express receive stream {}: {error}",
                            send.stream_id
                        );
                        if let Some(cb) = on_event {
                            cb(crate::NativeEvent::FileReceiveFailed {
                                stream_id: send.stream_id,
                                error: error.to_string(),
                            });
                        }
                        self.send_stream_rcv_end(peer, now, send.stream_id, -1)?;
                        return Ok(());
                    }
                    self.active_transfer_streams
                        .insert(send.stream_id, manifest_index);
                    self.send_stream_rcv_begin(peer, now, send.stream_id, 2)?;
                }
            }
            other => {
                println!(
                    "<- express control selector {other} ({} bytes)",
                    bytes.len()
                );
            }
        }
        Ok(())
    }

    fn handle_synergy_stream_event(
        &mut self,
        peer: SocketAddr,
        now: u32,
        send_id: i32,
        event_type: StreamEventType,
        meta: Option<StreamSendMeta>,
    ) -> Result<(), Box<dyn std::error::Error>> {
        match event_type {
            StreamEventType::StreamSend => {
                let Some(meta) = meta else {
                    self.send_synergy_stream_event(peer, now, send_id, StreamEventType::Failed)?;
                    return Ok(());
                };
                if meta.total_length < 0 {
                    self.send_synergy_stream_event(peer, now, send_id, StreamEventType::Failed)?;
                    return Ok(());
                }
                let session_id = parse_synergy_session_id(&meta.tag);
                let filename = sanitize_synergy_filename(&meta.file_name);
                if let Err(err) = std::fs::create_dir_all(&self.inbox_dir) {
                    eprintln!("<- synergy failed to create inbox dir: {err}");
                    self.send_synergy_stream_event(peer, now, send_id, StreamEventType::Failed)?;
                    return Ok(());
                }
                let temp_path = self.inbox_dir.join(format!(".{filename}.{send_id}.part"));
                match File::create(&temp_path) {
                    Ok(file) => {
                        println!(
                            "<- synergy inbound StreamSend id={send_id} ({filename:?}, {} bytes, session={session_id})",
                            meta.total_length
                        );
                        self.synergy_incoming.insert(
                            send_id,
                            SynergyIncomingStream {
                                session_id,
                                filename,
                                total_length: meta.total_length,
                                received: 0,
                                temp_path,
                                file,
                            },
                        );
                        self.send_synergy_stream_event(
                            peer,
                            now,
                            send_id,
                            StreamEventType::Accepted,
                        )?;
                    }
                    Err(err) => {
                        eprintln!("<- synergy failed to create staging file: {err}");
                        self.send_synergy_stream_event(
                            peer,
                            now,
                            send_id,
                            StreamEventType::Failed,
                        )?;
                    }
                }
            }
            StreamEventType::Cancel | StreamEventType::Failed => {
                if let Some(stream) = self.synergy_incoming.remove(&send_id) {
                    let _ = std::fs::remove_file(&stream.temp_path);
                    println!(
                        "<- synergy inbound stream {send_id} aborted ({event_type:?}, {:?})",
                        stream.filename
                    );
                }
            }
            StreamEventType::Accepted | StreamEventType::Succeeded => {}
        }
        Ok(())
    }

    fn handle_synergy_stream_data(
        &mut self,
        peer: SocketAddr,
        now: u32,
        send_id: i32,
        offset: i64,
        length: i32,
        payload: &[u8],
    ) -> Result<(), Box<dyn std::error::Error>> {
        if offset < 0 {
            if let Some(stream) = self.synergy_incoming.remove(&send_id) {
                let _ = std::fs::remove_file(&stream.temp_path);
            }
            return Ok(());
        }
        if length == 0 {
            let Some(mut stream) = self.synergy_incoming.remove(&send_id) else {
                return Ok(());
            };
            if offset != stream.total_length || stream.received != stream.total_length {
                let _ = std::fs::remove_file(&stream.temp_path);
                eprintln!(
                    "<- synergy inbound stream {send_id} size mismatch (offset={offset}, received={}, expected={})",
                    stream.received, stream.total_length
                );
                self.send_synergy_stream_event(peer, now, send_id, StreamEventType::Failed)?;
                return Ok(());
            }
            if let Err(err) = stream.file.flush() {
                let _ = std::fs::remove_file(&stream.temp_path);
                eprintln!("<- synergy inbound stream {send_id} flush failed: {err}");
                self.send_synergy_stream_event(peer, now, send_id, StreamEventType::Failed)?;
                return Ok(());
            }
            drop(stream.file);
            match publish_staged_file(&stream.temp_path, &self.inbox_dir, &stream.filename) {
                Ok(final_path) => {
                    let bytes = u64::try_from(stream.received).unwrap_or(0);
                    println!(
                        "<= synergy inbound received {} ({bytes} bytes, session={})",
                        final_path.display(),
                        stream.session_id
                    );
                    self.send_synergy_stream_event(peer, now, send_id, StreamEventType::Succeeded)?;
                    self.synergy_events.push_back(SynergyEvent::FileReceived {
                        session_id: stream.session_id,
                        filename: stream.filename,
                        path: final_path,
                        bytes,
                    });
                }
                Err(err) => {
                    let _ = std::fs::remove_file(&stream.temp_path);
                    eprintln!("<- synergy inbound publish failed: {err}");
                    self.send_synergy_stream_event(peer, now, send_id, StreamEventType::Failed)?;
                }
            }
            return Ok(());
        }

        let Some(stream) = self.synergy_incoming.get_mut(&send_id) else {
            return Ok(());
        };
        let chunk_len = usize::try_from(length).unwrap_or(usize::MAX);
        if offset != stream.received
            || chunk_len != payload.len()
            || stream.received.saturating_add(i64::from(length)) > stream.total_length
        {
            if let Some(removed) = self.synergy_incoming.remove(&send_id) {
                let _ = std::fs::remove_file(&removed.temp_path);
            }
            self.send_synergy_stream_event(peer, now, send_id, StreamEventType::Failed)?;
            return Ok(());
        }
        if let Err(err) = stream.file.write_all(payload) {
            eprintln!("<- synergy inbound write failed: {err}");
            if let Some(removed) = self.synergy_incoming.remove(&send_id) {
                let _ = std::fs::remove_file(&removed.temp_path);
            }
            self.send_synergy_stream_event(peer, now, send_id, StreamEventType::Failed)?;
            return Ok(());
        }
        stream.received += i64::from(length);
        Ok(())
    }

    fn send_synergy_stream_event(
        &mut self,
        peer: SocketAddr,
        now: u32,
        send_id: i32,
        event_type: StreamEventType,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let cf = ChannelPayload::StreamEvent {
            send_id,
            event_type,
            meta: None,
        }
        .encode();
        self.send_channel_frame(peer, now, &cf)
    }

    fn accept_file_request(
        &mut self,
        peer: SocketAddr,
        now: u32,
        request: &FileSendRequest,
    ) -> Result<(), Box<dyn std::error::Error>> {
        // Remember the accepted manifest. Later StreamSnd frames are matched
        // against it so a retried announcement of an already-saved file is
        // acknowledged, not published again as `filename (1)`.
        let same_task = !request.task_id.is_empty()
            && self
                .transfer_manifest
                .as_ref()
                .is_some_and(|manifest| manifest.task_id == request.task_id);
        if !same_task {
            self.active_transfer_streams.clear();
            self.completed_transfer_streams.clear();
            self.transfer_manifest = Some(IncomingTransfer::new(
                request.task_id.clone(),
                request.files.clone(),
            ));
        }
        println!("-> accepting file offer (version {})", request.version);
        let reply =
            FileSendRequestResponse::accept_with_task(request.version, request.task_id.clone())
                .encode_envelope();
        self.send_file_protocol_response(peer, now, &reply)
    }

    fn respond_pending_file_offer(
        &mut self,
        now: u32,
        accept: bool,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some(pending) = self.pending_file_offer.take() else {
            return Ok(());
        };
        if accept {
            self.accept_file_request(pending.peer, now, &pending.request)
        } else {
            println!(
                "-> rejecting file offer {} (declined by user)",
                pending.offer_id
            );
            let reply =
                FileSendRequestResponse::reject(pending.request.version, 1).encode_envelope();
            self.send_file_protocol_response(pending.peer, now, &reply)
        }
    }

    fn set_require_approval(&mut self, require: bool) {
        if matches!(
            self.file_policy,
            IncomingFilePolicy::AutoAccept | IncomingFilePolicy::RequireApproval
        ) {
            self.file_policy = if require {
                IncomingFilePolicy::RequireApproval
            } else {
                IncomingFilePolicy::AutoAccept
            };
        }
    }

    fn handle_file_send_request(
        &mut self,
        peer: SocketAddr,
        peer_did: &str,
        now: u32,
        request: FileSendRequest,
        on_event: Option<&dyn Fn(crate::NativeEvent)>,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let names: Vec<String> = request
            .files
            .iter()
            .map(|file| format!("{} ({} B)", file.name, file.size))
            .collect();
        println!(
            "<- file offer from {:?} (task {}): {}",
            request.device_name,
            request.task_id,
            names.join(", ")
        );
        if self.file_policy == IncomingFilePolicy::RequireApproval
            && let Some(cb) = on_event
        {
            let offer_id = NEXT_FILE_OFFER_ID.fetch_add(1, Ordering::Relaxed);
            let file_count = request.files.len().max(1);
            let total_bytes: u64 = request
                .files
                .iter()
                .fold(0_u64, |acc, f| acc.saturating_add(f.size));
            let first_name = request
                .files
                .first()
                .map(|f| f.name.trim())
                .filter(|s| !s.is_empty())
                .unwrap_or("文件");
            let summary = if request.files.len() > 1 {
                format!("{first_name} 等 {} 个文件", request.files.len())
            } else {
                first_name.to_owned()
            };
            let sender_name = request.device_name.trim().to_owned();
            self.pending_file_offer = Some(PendingFileOffer {
                offer_id,
                peer,
                request,
            });
            cb(crate::NativeEvent::FileTransferApprovalRequested {
                offer_id,
                peer_did: peer_did.to_owned(),
                sender_name,
                file_count,
                total_bytes,
                summary,
            });
            return Ok(());
        }
        if matches!(
            self.file_policy,
            IncomingFilePolicy::AutoAccept | IncomingFilePolicy::RequireApproval
        ) {
            self.accept_file_request(peer, now, &request)?;
        } else {
            println!("-> rejecting file offer (auto_accept disabled)");
            let reply = FileSendRequestResponse::reject(request.version, 1).encode_envelope();
            self.send_file_protocol_response(peer, now, &reply)?;
        }
        Ok(())
    }

    fn handle_file_protocol(
        &mut self,
        peer: SocketAddr,
        peer_did: &str,
        now: u32,
        _sn: i32,
        bytes: &[u8],
        on_event: Option<&dyn Fn(crate::NativeEvent)>,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let protocol = match FileSendProtocol::decode(bytes) {
            Ok(protocol) => protocol,
            Err(error) => {
                eprintln!(
                    "<- invalid FileSendProtocol ({} bytes): {error}",
                    bytes.len()
                );
                return Ok(());
            }
        };
        match protocol.msg_type {
            TYPE_SEND_REQUEST => {
                let request = FileSendRequest::decode(&protocol.data)?;
                self.handle_file_send_request(peer, peer_did, now, request, on_event)?;
            }
            TYPE_SEND_COMPLETE => {
                let complete = FileSendComplete::decode(&protocol.data)?;
                println!(
                    "<- file transfer complete (task {}, version {})",
                    complete.task_id, complete.version
                );
                let reply = FileSendComplete {
                    version: complete.version,
                    task_id: String::new(),
                }
                .encode_response();
                self.send_file_protocol_response(peer, now, &reply)?;
                self.completed_tasks += 1;
            }
            TYPE_SEND_REQUEST_RESPONSE => {
                let response = FileSendRequestResponse::decode(&protocol.data)?;
                println!(
                    "<- file request response (version {}, reject {})",
                    response.version, response.reject_reason
                );
            }
            TYPE_SEND_COMPLETE_RESPONSE => {
                let response = FileSendComplete::decode(&protocol.data)?;
                println!("<- file complete response (version {})", response.version);
            }
            kind => {
                println!(
                    "<- FileSendProtocol kind={kind}, {} bytes",
                    protocol.data.len()
                );
            }
        }
        Ok(())
    }

    fn send_file_protocol_response(
        &mut self,
        peer: SocketAddr,
        now: u32,
        reply: &[u8],
    ) -> Result<(), Box<dyn std::error::Error>> {
        let sn = self.next_control_serial();
        println!(
            "-> express byte response serial {sn} ({} bytes)",
            reply.len()
        );
        for chunk_frame in ByteStreamChunk::encode_all(sn, reply) {
            self.send_express_frame(peer, now, &chunk_frame)?;
        }
        Ok(())
    }

    fn next_control_serial(&mut self) -> i32 {
        let serial = self.next_control_serial;
        self.next_control_serial = self.next_control_serial.wrapping_add(1);
        serial
    }

    fn send_stream_rcv_begin(
        &mut self,
        peer: SocketAddr,
        now: u32,
        stream_id: i32,
        mode: i32,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let begin = StreamRcvBegin {
            serial: self.next_control_serial(),
            stream_id,
            mode,
        };
        println!(
            "-> stream receive begin serial {}, stream {}, mode {}",
            begin.serial, begin.stream_id, begin.mode
        );
        self.send_express_frame(peer, now, &begin.encode())
    }

    fn send_stream_rcv_end(
        &mut self,
        peer: SocketAddr,
        now: u32,
        stream_id: i32,
        result: i32,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let end = StreamRcvEnd {
            serial: self.next_control_serial(),
            stream_id,
            result,
        };
        println!(
            "-> stream receive end serial {}, stream {}, result {}",
            end.serial, end.stream_id, end.result
        );
        self.send_express_frame(peer, now, &end.encode())
    }

    fn send_channel_frame(
        &mut self,
        peer: SocketAddr,
        now: u32,
        channel_frame: &[u8],
    ) -> Result<(), Box<dyn std::error::Error>> {
        // Single-layer SocketPacket framing (matches SocketPacket::Pack + FragmentUtils::Assemble):
        // use 81 04 when the ChannelFrame fits within peer_mtu, otherwise 82 58 fragments.
        if channel_frame.len() + 32 <= self.peer_mtu.min(usize::from(u16::MAX)) {
            let outer = socket_crypto::seal(&self.transport_key, channel_frame)?;
            send(
                &self.socket,
                peer,
                self.endpoint.send_datagrams(&outer, now)?,
            )?;
        } else {
            let fragments = socket_crypto::seal_channel_fragments(
                &self.transport_key,
                channel_frame,
                self.peer_mtu,
            )?;
            for fragment in fragments {
                send(
                    &self.socket,
                    peer,
                    self.endpoint.send_datagrams(&fragment, now)?,
                )?;
            }
        }
        Ok(())
    }

    fn send_clip_pull_message(
        &mut self,
        peer: SocketAddr,
        now: u32,
        msg: &ClipChannelMessage,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let channel_frame = ChannelPayload::Message {
            payload: msg.encode(),
            message_type: CLIP_PULL_MESSAGE_TYPE,
        }
        .encode();
        self.send_channel_frame(peer, now, &channel_frame)
    }

    fn send_clip_packet(
        &mut self,
        peer: SocketAddr,
        now: u32,
        packet: &ClipPacket,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let channel_frame = ChannelPayload::Message {
            payload: packet.encode(),
            message_type: CLIP_MESSAGE_TYPE,
        }
        .encode();
        self.send_channel_frame(peer, now, &channel_frame)
    }

    fn send_express_frame(
        &mut self,
        peer: SocketAddr,
        now: u32,
        express_bytes: &[u8],
    ) -> Result<(), Box<dyn std::error::Error>> {
        let channel_frame = ChannelPayload::Bytes(express_bytes.to_vec()).encode();
        self.send_channel_frame(peer, now, &channel_frame)
    }
}

