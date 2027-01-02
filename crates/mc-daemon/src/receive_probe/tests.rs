    use super::*;
    use mc_express::live::ExpressDataClient;
    use mc_identity::device_key::DeviceKey;
    use mc_proto::channel::PortResponse;
    use mc_proto::file_send::FileInfo;
    use mc_proto::hello::DeviceInfo;

    #[test]
    fn manifest_matching_tolerates_document_metadata_differences() {
        let manifest = IncomingTransfer::new(
            "document-task".to_owned(),
            vec![FileInfo {
                name: "年度总结.pdf".to_owned(),
                size: 1_200,
                id: "provider-file-id".to_owned(),
                hash: String::new(),
                mime_type: "application/pdf".to_owned(),
            }],
        );
        let stream = StreamSend {
            reserved: 0,
            stream_id: 4,
            content_length: 2_048,
            filename: r"content://provider/年度总结.pdf".to_owned(),
            mime_type: "application/pdf".to_owned(),
            extra: "different-local-id".to_owned(),
        };

        assert_eq!(
            manifest.match_stream(&stream),
            Some(0),
            "a document provider may expose a different size, path prefix, or file id"
        );

        let unrelated = StreamSend {
            filename: "another.docx".to_owned(),
            extra: "unrelated".to_owned(),
            ..stream
        };
        assert_eq!(manifest.match_stream(&unrelated), None);
    }

    #[test]
    fn pcmanager_file_offer_is_recognized_as_file_transfer() {
        assert_eq!(
            classify_service("pcmanager:miLyraShareTransfer"),
            Some(ServiceKind::FileTransfer),
            "phone -> Windows file offers use the PC manager app id"
        );
        assert_eq!(
            classify_service("com.miui.mishare.connectivity:miLyraShareTransfer"),
            Some(ServiceKind::FileTransfer)
        );
        assert_eq!(
            classify_service("pcmanager:synergy"),
            Some(ServiceKind::Synergy)
        );
        assert_eq!(
            classify_service("pcmanager:universalClipboard"),
            Some(ServiceKind::Clipboard)
        );
        assert_eq!(
            classify_service("com.xiaomi.hyperConnect:universalClipboard"),
            Some(ServiceKind::Clipboard)
        );
        assert_eq!(classify_service("pcmanager:unknown"), None);
    }

    #[test]
    fn clipboard_packet_preview_truncates_the_sent_text() {
        let long = "长".repeat(CLIPBOARD_PREVIEW_CHARS + 5);
        let msg = BroadcastMessage::from_text(&long);
        let (base, extend) = msg.encode();
        let long_pkt = ClipPacket {
            sequence: 1,
            source_did: String::new(),
            base,
            extend,
            full_text: Some(long),
        };
        let preview = clipboard_packet_preview(&long_pkt);
        assert_eq!(preview.chars().count(), CLIPBOARD_PREVIEW_CHARS + 1);
        assert!(preview.ends_with('…'), "{preview}");

        let short = BroadcastMessage::from_text("短文本");
        let (base, extend) = short.encode();
        let short_pkt = ClipPacket {
            sequence: 2,
            source_did: String::new(),
            base,
            extend,
            full_text: None,
        };
        assert_eq!(clipboard_packet_preview(&short_pkt), "短文本");
    }

    #[test]
    fn transient_udp_receive_errors_are_retried() {
        for kind in [
            ErrorKind::WouldBlock,
            ErrorKind::TimedOut,
            ErrorKind::Interrupted,
            ErrorKind::ConnectionReset,
            ErrorKind::ConnectionAborted,
            ErrorKind::ConnectionRefused,
        ] {
            assert!(
                crate::udp_recv_error_is_benign(&io::Error::from(kind)),
                "{kind:?} must not terminate the receiver"
            );
        }
        assert!(!crate::udp_recv_error_is_benign(&io::Error::from(
            ErrorKind::InvalidInput
        )));
    }

    #[test]
    fn logical_conn_disconnect_clears_a_zombie_synced_mesh() {
        let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
        let remote: SocketAddr = "127.0.0.1:40001".parse().unwrap();
        let mut link = Link {
            endpoint: Endpoint::new(),
            remote,
            peer_did: "12345678".to_owned(),
            peer_account_hash: "0000".to_owned(),
            last_seen: Instant::now(),
            keepalive_enabled: true,
            last_ping: Instant::now(),
            offer: OfferStage::Idle,
            outbound_mesh: None,
            outbound_synergy: None,
            next_local_seq: 1,
            channel_sockets: Vec::new(),
            mesh: Some(MeshChannel {
                app_query: None,
                subscription: Subscription::default(),
                notifications_denied: false,
                reactive_unsub_sent: HashSet::new(),
                account_peer: DidShort::parse("12345678").ok(),
                tx: 0x1234_5678,
                local_seq: 1,
                peer_seq: 1,
                mc_seq: 1,
                key: Box::new(RecordKey::new(&[0_u8; 32])),
                synced: true,
                pending_sync: None,
            }),
            mesh_disconnected: false,
        };
        let trust_state = TrustRuntimeState::new("TESTMAC1".to_owned(), String::new());
        let inbox = std::env::temp_dir();
        let ctx = InboundContext {
            socket: &socket,
            now: 1_000,
            local_name: "Test Mac",
            offer_mode: OfferMode::Observe,
            inbox_dir: inbox.as_path(),
            synergy_staging_dir: None,
            auto_accept: false,
            identity_bundle: None,
            trust_state: &trust_state,
            on_event: None,
        };
        let mut notif_state = NotificationRuntimeState::new(false, notification_config_path());
        // A disconnect for a sibling logical channel (different tx and seq 2)
        // must NOT tear down the live 00150323 Mesh.
        let other_disconnect = Message {
            kind: Some(announce::KIND),
            bytes: announce::build_disconnect_with_seq(0x9999_8888, 2, 2),
        };
        link.handle_announcement(&other_disconnect, &ctx, &mut notif_state)
            .unwrap();
        assert!(
            link.mesh.is_some(),
            "disconnect for another logical channel must keep Mesh alive"
        );
        assert!(!link.mesh_disconnected);

        let message = Message {
            kind: Some(announce::KIND),
            bytes: announce::build_disconnect(0x1234_5678),
        };

        link.handle_announcement(&message, &ctx, &mut notif_state)
            .unwrap();

        assert!(link.mesh.is_none(), "category 4 must drop the logical Mesh");
        assert!(
            link.mesh_disconnected,
            "the receiver must emit a reconnect signal"
        );
        assert!(
            !link.keepalive_enabled,
            "idle link without channels should stop keepalive after Mesh drop"
        );
    }

    #[cfg(windows)]
    #[test]
    fn receiver_keeps_serving_after_a_windows_udp_connection_reset() {
        use std::net::Ipv4Addr;

        fn arm_reset(socket: &UdpSocket) -> bool {
            let Ok(closed) = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)) else {
                return false;
            };
            let closed_addr = closed.local_addr().expect("bound closed probe socket");
            drop(closed);
            if socket.send_to(b"x", closed_addr).is_err() {
                return false;
            }
            // Let the loopback ICMP Port Unreachable queue WSAECONNRESET.
            std::thread::sleep(Duration::from_millis(100));
            true
        }

        // Only assert the receiver behavior where this Windows environment
        // actually delivers the reset; unusual network configurations may not.
        let probe = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        probe
            .set_read_timeout(Some(Duration::from_millis(400)))
            .unwrap();
        if !arm_reset(&probe) {
            return;
        }
        let mut buf = [0_u8; 8];
        if !matches!(
            probe.recv_from(&mut buf),
            Err(error) if error.kind() == ErrorKind::ConnectionReset
        ) {
            return;
        }

        let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        assert!(arm_reset(&socket), "failed to queue WSAECONNRESET");

        // A valid phone Hello queued behind the reset must still be greeted
        // once the receiver survives and reads the next datagram.
        let phone = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let mut phone_ep = Endpoint::new();
        let hello = Hello {
            role: 1,
            body_field: 3,
            device: DeviceInfo {
                device_id: "12345678".to_owned(),
                ..DeviceInfo::default()
            },
            ..Hello::default()
        };
        for datagram in phone_ep.send_datagrams(&hello.to_bytes(), 10).unwrap() {
            phone
                .send_to(&datagram, socket.local_addr().unwrap())
                .unwrap();
        }

        let options = ReceiveOptions {
            template: None,
            identity: DidShort::parse("0F1E2D3C").unwrap(),
            name: "reset-test",
            phone: None,
            port: 0,
            duration: Some(Duration::from_millis(300)),
            offer_mode: OfferMode::ReceiveFiles,
            inbox_dir: std::env::temp_dir(),
            auto_accept: true,
            clipboard: false,
            external_clipboard: false,
            notification_sync: false,
            discoverable_by_everyone: true,
            identity_bundle: None,
        };
        let stop = std::sync::atomic::AtomicBool::new(false);
        let outcome = run_udp_loop_with_clipboard_and_events::<NoopPasteboard>(
            &socket, None, &options, None, &stop, None, None,
        );
        let summary = outcome
            .unwrap_or_else(|error| panic!("WSAECONNRESET terminated the receiver: {error}"));
        assert_eq!(
            summary.greeted, 1,
            "the Hello queued after WSAECONNRESET was not processed"
        );
    }

    #[test]
    fn answers_the_phone_initiated_hello_and_acks_its_sequence() {
        let request = Hello {
            role: 1,
            body_field: 3,
            device: DeviceInfo {
                device_id: "12345678".to_owned(),
                ..DeviceInfo::default()
            },
            ..Hello::default()
        };
        let mut phone = Endpoint::new();
        let packet = phone.send(&request.to_bytes(), 10).unwrap();
        let (mut mac, decoded) = incoming_hello(&packet, 15).unwrap();
        assert_eq!(decoded, request);
        let identity = DidShort::parse("11223344").unwrap();
        let answer = HelloRole::Responder.build(identity, "Test Mac", "0000");
        let answer = phone
            .receive(&mac.send(&answer.to_bytes(), 20).unwrap(), 25)
            .unwrap();
        let answer = Hello::parse(&answer[0].bytes).unwrap();
        assert_eq!((answer.role, answer.body_field), (2, 4));
        assert_eq!(answer.device.device_id, identity.to_text());
        assert_eq!(answer.device.account_hash, "0000");
        assert_eq!(phone.session().in_flight(), 0);
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn mirror_primary_accepts_phone_share_when_hyperos_reuses_its_mesh_registration() {
        use std::cell::RefCell;

        let staging = std::env::temp_dir().join(format!("mcl-mirror-share-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&staging);
        std::fs::create_dir_all(&staging).unwrap();

        let mac_sock = UdpSocket::bind("127.0.0.1:0").unwrap();
        mac_sock.set_nonblocking(true).unwrap();
        let phone_sock = UdpSocket::bind("127.0.0.1:0").unwrap();
        phone_sock
            .set_read_timeout(Some(Duration::from_millis(50)))
            .unwrap();
        let phone_addr = phone_sock.local_addr().unwrap();

        let mut phone_ep = Endpoint::new();
        let mut now = 10_u32;
        let bridge = RefCell::new(MirrorPrimaryBridge {
            socket: mac_sock,
            session: Link {
                endpoint: Endpoint::new(),
                remote: phone_addr,
                peer_did: "12345678".to_owned(),
                peer_account_hash: "0000".to_owned(),
                last_seen: Instant::now(),
                keepalive_enabled: false,
                last_ping: Instant::now(),
                offer: OfferStage::Idle,
                outbound_mesh: None,
                outbound_synergy: None,
                next_local_seq: 1,
                channel_sockets: Vec::new(),
                mesh: None,
                mesh_disconnected: false,
            },
            trust_state: TrustRuntimeState::new("TESTMAC1".to_owned(), String::new()),
            started: Instant::now(),
            local_name: "MCL Mirror".to_owned(),
            pending_messages: Vec::new(),
            drag_staging_dir: staging.clone(),
            receive_file_offers: false,
            file_inbox_dir: None,
        });
        // The cast pre-registration makes HyperOS choose this primary, so it
        // must be able to accept the file offer, not only confirm the link.
        bridge.borrow_mut().enable_file_receive(staging.clone());
        let events: RefCell<Vec<crate::NativeEvent>> = RefCell::new(Vec::new());

        let mut primary_exchange = |payload: &[u8], now: &mut u32| -> Vec<Message> {
            let mut pbuffer = [0_u8; 4096];
            *now += 10;
            let mac_addr = bridge.borrow().socket.local_addr().unwrap();
            send(
                &phone_sock,
                mac_addr,
                phone_ep.send_datagrams(payload, *now).unwrap(),
            )
            .unwrap();
            let mut out = Vec::new();
            for _ in 0..6 {
                std::thread::sleep(Duration::from_millis(2));
                bridge
                    .borrow_mut()
                    .poll(None, &|ev| events.borrow_mut().push(ev))
                    .unwrap();
                loop {
                    match phone_sock.recv_from(&mut pbuffer) {
                        Ok((n, _)) => {
                            out.extend(phone_ep.receive(&pbuffer[..n], *now).unwrap());
                            send(
                                &phone_sock,
                                mac_addr,
                                phone_ep.flush_datagrams(*now).unwrap(),
                            )
                            .unwrap();
                        }
                        Err(error)
                            if matches!(
                                error.kind(),
                                ErrorKind::WouldBlock | ErrorKind::TimedOut
                            ) =>
                        {
                            break;
                        }
                        Err(error) => panic!("{error}"),
                    }
                }
            }
            out
        };

        let tx = 1_764_154_901_000_u64;
        let offer = announce::build_service_offer("pcmanager:miLyraShareTransfer", tx);
        let replies = primary_exchange(&offer, &mut now);
        assert_eq!(Announcement::parse(&replies[0].bytes).unwrap().category, 5);

        let replies = primary_exchange(&announce::build_file_status_request(tx), &mut now);
        assert_eq!(
            Announcement::parse(&replies[0].bytes)
                .unwrap()
                .file_auth_response,
            Some(announce::FileAuthResponse::Status(203))
        );

        let phone_key = DeviceKey::generate();
        let phone_random = [0x3c_u8; 32];
        let replies = primary_exchange(
            &announce::build_file_key_request(&phone_random, &phone_key.public_point(), tx),
            &mut now,
        );
        let key_resp = Announcement::parse(&replies[0].bytes).unwrap();
        let peer_pub = match key_resp.file_auth_response {
            Some(announce::FileAuthResponse::Key(peer)) => peer,
            other => panic!("expected peer public key response, got {other:?}"),
        };
        let phone_record_key =
            RecordKey::finish_initiator(&phone_key, &phone_random, &peer_pub).unwrap();

        let port_req = PortRequest {
            peer_channel: 7,
            transport_key: [0x2a; 32],
            initiator_random: vec![0x1b; 32],
        };
        let logi_req = ConnectionRequest {
            service: "pcmanager:miLyraShareTransfer".to_owned(),
            private_data: port_req.to_user_info(0),
        }
        .encode();
        let protected_req =
            announce::wrap_protected(tx, &phone_record_key.seal(&logi_req).unwrap());
        let replies = primary_exchange(&protected_req, &mut now);
        let mac_logi_resp = Announcement::parse(&replies[0].bytes).unwrap();
        let opened = phone_record_key
            .open(mac_logi_resp.protected_body.as_deref().unwrap())
            .unwrap();
        assert_eq!(logical::connection_response_status(&opened).unwrap().0, 0);

        let protected_ack = announce::wrap_protected(
            tx,
            &phone_record_key.seal(&logical::response_ack(0)).unwrap(),
        );
        let replies = primary_exchange(&protected_ack, &mut now);
        let (env, _) = Envelope::parse(&replies[0].bytes).unwrap();
        let port_response =
            PortResponse::decode(&phone_record_key.open(&env.body[2..]).unwrap()).unwrap();
        assert_eq!(port_response.peer_channel, 7);
        assert_eq!(port_response.local_channel, PROBE_CHANNEL_ID);

        let phone_ch_sock = UdpSocket::bind("127.0.0.1:0").unwrap();
        phone_ch_sock
            .set_read_timeout(Some(Duration::from_millis(50)))
            .unwrap();
        let mac_ch_addr: SocketAddr = format!("127.0.0.1:{}", port_response.local_port)
            .parse()
            .unwrap();
        let mut phone_ch_ep = Endpoint::new();
        let transport_key = RecordKey::new(&port_req.transport_key);

        let mut channel_pump = |outgoing: Option<&[u8]>, now: &mut u32| -> Vec<Vec<u8>> {
            let mut cbuf = [0_u8; 4096];
            *now += 10;
            if let Some(raw) = outgoing {
                send(
                    &phone_ch_sock,
                    mac_ch_addr,
                    phone_ch_ep.send_datagrams(raw, *now).unwrap(),
                )
                .unwrap();
                std::thread::sleep(Duration::from_millis(5));
            }
            bridge
                .borrow_mut()
                .poll(None, &|ev| events.borrow_mut().push(ev))
                .unwrap();
            let mut out = Vec::new();
            loop {
                match phone_ch_sock.recv_from(&mut cbuf) {
                    Ok((n, _)) => {
                        for msg in phone_ch_ep.receive(&cbuf[..n], *now).unwrap() {
                            out.push(msg.bytes);
                        }
                        send(
                            &phone_ch_sock,
                            mac_ch_addr,
                            phone_ch_ep.flush_datagrams(*now).unwrap(),
                        )
                        .unwrap();
                    }
                    Err(error)
                        if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) =>
                    {
                        break;
                    }
                    Err(error) => panic!("{error}"),
                }
            }
            out
        };

        let negotiation = SocketNegotiation {
            target_channel: port_response.local_channel,
            sync_send: true,
            mtu: DEFAULT_CHANNEL_MTU,
        }
        .encode();
        let ch_msgs = channel_pump(Some(&negotiation), &mut now);
        assert_eq!(ch_msgs.len(), 1);
        assert_eq!(
            SocketNegotiationResponse::decode(&ch_msgs[0])
                .unwrap()
                .channel_id,
            PROBE_CHANNEL_ID
        );

        let mut handshake_raw = None;
        for _ in 0..20 {
            std::thread::sleep(Duration::from_millis(15));
            let msgs = channel_pump(None, &mut now);
            if let Some(first) = msgs.into_iter().next() {
                handshake_raw = Some(first);
                break;
            }
        }
        let handshake_bytes = socket_crypto::open(&transport_key, &handshake_raw.unwrap()).unwrap();
        let ChannelPayload::Bytes(handshake_express) =
            ChannelPayload::decode(&handshake_bytes).unwrap()
        else {
            panic!("expected ChannelPayload::Bytes");
        };
        let handshake =
            ExpressHandshake::decode(ExpressFrame::decode(&handshake_express).unwrap()).unwrap();
        assert!(handshake.data_port != 0);
        assert_eq!(handshake.trans_key.len(), 16);

        let send_express = |express_raw: &[u8]| -> Vec<u8> {
            let cf = ChannelPayload::Bytes(express_raw.to_vec()).encode();
            socket_crypto::seal(&transport_key, &cf).unwrap()
        };
        let decode_express = |raw: &[u8]| -> ExpressFrame<'static> {
            let ch = socket_crypto::open(&transport_key, raw).unwrap();
            let ChannelPayload::Bytes(eb) = ChannelPayload::decode(&ch).unwrap() else {
                panic!("expected Bytes");
            };
            let leaked: &'static [u8] = Box::leak(eb.into_boxed_slice());
            ExpressFrame::decode(leaked).unwrap()
        };

        let file_bytes: Vec<u8> = (0..(64 * 1024))
            .map(|i| u8::try_from((i * 23 + 7) % 251).unwrap())
            .collect();
        let request = FileSendRequest {
            version: 1,
            device_name: "Xiaomi 16".to_owned(),
            task_id: "550e8400-e29b-41d4-a716-446655440001".to_owned(),
            thumbnail: Vec::new(),
            files: vec![FileInfo {
                name: "shared-while-casting.jpg".to_owned(),
                size: file_bytes.len() as u64,
                id: "1".to_owned(),
                hash: String::new(),
                mime_type: "image/jpeg".to_owned(),
            }],
        }
        .encode_envelope();
        let req_chunks = ByteStreamChunk::encode_all(0, &request);
        let ch_msgs = channel_pump(Some(&send_express(&req_chunks[0])), &mut now);
        assert_eq!(ch_msgs.len(), 1);
        let accept = ByteStreamChunk::decode(decode_express(&ch_msgs[0])).unwrap();
        let accept_proto = FileSendProtocol::decode(&accept.data).unwrap();
        assert_eq!(accept_proto.msg_type, TYPE_SEND_REQUEST_RESPONSE);
        assert_eq!(
            FileSendRequestResponse::decode(&accept_proto.data)
                .unwrap()
                .reject_reason,
            0,
            "the mirror primary must accept the share that HyperOS routes to it"
        );

        let stream_send = StreamSend {
            reserved: 0,
            stream_id: 29,
            content_length: i64::try_from(file_bytes.len()).unwrap(),
            filename: "shared-while-casting.jpg".to_owned(),
            mime_type: "image/jpeg".to_owned(),
            extra: String::new(),
        }
        .encode();
        let ch_msgs = channel_pump(Some(&send_express(&stream_send)), &mut now);
        assert_eq!(ch_msgs.len(), 1);
        assert_eq!(
            StreamRcvBegin::decode(decode_express(&ch_msgs[0])).unwrap(),
            StreamRcvBegin {
                serial: 1,
                stream_id: 29,
                mode: 2
            }
        );

        let data_addr: SocketAddr = format!("127.0.0.1:{}", handshake.data_port)
            .parse()
            .unwrap();
        let mut data_client =
            ExpressDataClient::connect(data_addr, &handshake.trans_key, 4).unwrap();
        assert_eq!(
            data_client
                .send_stream(29, &mut file_bytes.as_slice(), 16 * 1024)
                .unwrap(),
            file_bytes.len() as u64
        );
        data_client.close();

        let mut received_end = None;
        for _ in 0..60 {
            std::thread::sleep(Duration::from_millis(20));
            let msgs = channel_pump(None, &mut now);
            if let Some(first) = msgs.first() {
                received_end = Some(StreamRcvEnd::decode(decode_express(first)).unwrap());
                break;
            }
        }
        assert_eq!(
            received_end,
            Some(StreamRcvEnd {
                serial: 2,
                stream_id: 29,
                result: 1
            })
        );

        // Drain one more tick so the bridge reports the completed file.
        std::thread::sleep(Duration::from_millis(10));
        let _ = channel_pump(None, &mut now);
        drop(channel_pump);
        drop(primary_exchange);
        assert_eq!(
            std::fs::read(staging.join("shared-while-casting.jpg")).unwrap(),
            file_bytes
        );
        let events = events.into_inner();
        assert!(events.iter().any(|event| matches!(
            event,
            crate::NativeEvent::FileReceived { filename, bytes, .. }
                if filename == "shared-while-casting.jpg"
                    && *bytes == file_bytes.len() as u64
        )));
        let _ = std::fs::remove_dir_all(&staging);
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn full_loopback_native_file_receive_from_simulated_phone() {
        let inbox = std::env::temp_dir().join(format!("mcl-native-recv-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&inbox);
        std::fs::create_dir_all(&inbox).unwrap();

        let mac_sock = UdpSocket::bind("127.0.0.1:0").unwrap();
        mac_sock
            .set_read_timeout(Some(Duration::from_millis(50)))
            .unwrap();
        let mac_addr = mac_sock.local_addr().unwrap();

        let phone_sock = UdpSocket::bind("127.0.0.1:0").unwrap();
        phone_sock
            .set_read_timeout(Some(Duration::from_millis(50)))
            .unwrap();
        let phone_addr = phone_sock.local_addr().unwrap();

        let identity = DidShort::parse("0F1E2D3C").unwrap();
        let mut phone_ep = Endpoint::new();
        let mut now: u32 = 10;

        // 1. Hello exchange
        let hello = Hello {
            role: 1,
            body_field: 3,
            device: DeviceInfo {
                device_id: "12345678".to_owned(),
                ..DeviceInfo::default()
            },
            ..Hello::default()
        };
        send(
            &phone_sock,
            mac_addr,
            phone_ep.send_datagrams(&hello.to_bytes(), now).unwrap(),
        )
        .unwrap();

        let mut buf = [0_u8; 4096];
        let (len, from) = mac_sock.recv_from(&mut buf).unwrap();
        assert_eq!(from, phone_addr);
        let (mut mac_ep, _) = incoming_hello(&buf[..len], now).unwrap();
        send(
            &mac_sock,
            phone_addr,
            mac_ep
                .send_datagrams(
                    &HelloRole::Responder
                        .build(identity, "MCL Native", "0000")
                        .to_bytes(),
                    now,
                )
                .unwrap(),
        )
        .unwrap();
        let mut link = Link {
            endpoint: mac_ep,
            remote: phone_addr,
            peer_did: "11223344".to_owned(),
            peer_account_hash: "0000".to_owned(),
            last_seen: Instant::now(),
            keepalive_enabled: false,
            last_ping: Instant::now(),
            offer: OfferStage::Idle,
            outbound_mesh: None,
            outbound_synergy: None,
            next_local_seq: 1,
            channel_sockets: Vec::new(),
            mesh: None,
            mesh_disconnected: false,
        };

        // Drain phone hello response
        now += 10;
        let (len, _) = phone_sock.recv_from(&mut buf).unwrap();
        let msgs = phone_ep.receive(&buf[..len], now).unwrap();
        assert!(Hello::parse(&msgs[0].bytes).is_ok());

        // Helper to pump one primary round-trip from phone -> mac -> phone
        let mut trust_state = TrustRuntimeState::new("TESTMAC1".to_owned(), String::new());
        let mut primary_exchange = |payload: &[u8], now: &mut u32| -> Vec<Message> {
            *now += 10;
            send(
                &phone_sock,
                mac_addr,
                phone_ep.send_datagrams(payload, *now).unwrap(),
            )
            .unwrap();
            loop {
                match mac_sock.recv_from(&mut buf) {
                    Ok((n, _)) => {
                        let incoming = link.endpoint.receive(&buf[..n], *now).unwrap();
                        let mut notif_state =
                            NotificationRuntimeState::new(false, notification_config_path());
                        let ctx = InboundContext {
                            socket: &mac_sock,
                            now: *now,
                            local_name: "MCL Native",
                            offer_mode: OfferMode::ReceiveFiles,
                            inbox_dir: &inbox,
                            synergy_staging_dir: None,
                            auto_accept: true,
                            identity_bundle: None,
                            trust_state: &trust_state,
                            on_event: None,
                        };
                        for msg in incoming {
                            link.handle_message::<SystemPasteboard>(
                                &msg,
                                &ctx,
                                &mut notif_state,
                                None,
                            )
                            .unwrap();
                        }
                        send(
                            &mac_sock,
                            phone_addr,
                            link.endpoint.flush_datagrams(*now).unwrap(),
                        )
                        .unwrap();
                    }
                    Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                        break;
                    }
                    Err(e) => panic!("{e}"),
                }
            }
            let mut out = Vec::new();
            loop {
                match phone_sock.recv_from(&mut buf) {
                    Ok((n, _)) => {
                        out.extend(phone_ep.receive(&buf[..n], *now).unwrap());
                        send(
                            &phone_sock,
                            mac_addr,
                            phone_ep.flush_datagrams(*now).unwrap(),
                        )
                        .unwrap();
                    }
                    Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                        break;
                    }
                    Err(e) => panic!("{e}"),
                }
            }
            out
        };

        // 2. File offer -> offer ack
        let tx = 1_764_154_900_000_u64;
        let offer =
            announce::build_service_offer("com.xiaomi.hyperConnect:miLyraShareTransfer", tx);
        let replies = primary_exchange(&offer, &mut now);
        assert_eq!(Announcement::parse(&replies[0].bytes).unwrap().category, 5);

        // 3. Status query -> signed-out status (203)
        let replies = primary_exchange(&announce::build_file_status_request(tx), &mut now);
        assert_eq!(
            Announcement::parse(&replies[0].bytes)
                .unwrap()
                .file_auth_response,
            Some(announce::FileAuthResponse::Status(203))
        );

        // 4. ECDH key exchange
        let phone_key = DeviceKey::generate();
        let phone_random = [0x3c_u8; 32];
        let replies = primary_exchange(
            &announce::build_file_key_request(&phone_random, &phone_key.public_point(), tx),
            &mut now,
        );
        let key_resp = Announcement::parse(&replies[0].bytes).unwrap();
        let peer_pub = match key_resp.file_auth_response {
            Some(announce::FileAuthResponse::Key(peer)) => peer,
            other => panic!("expected peer public key response, got {other:?}"),
        };
        let phone_record_key =
            RecordKey::finish_initiator(&phone_key, &phone_random, &peer_pub).unwrap();

        // 5. Protected logical connection request carrying PortRequest
        let port_req = PortRequest {
            peer_channel: 7,
            transport_key: [0x2a; 32],
            initiator_random: vec![0x1b; 32],
        };
        let logi_req = ConnectionRequest {
            service: "com.xiaomi.hyperConnect:miLyraShareTransfer".to_owned(),
            private_data: port_req.to_user_info(0),
        }
        .encode();
        let protected_req =
            announce::wrap_protected(tx, &phone_record_key.seal(&logi_req).unwrap());
        let replies = primary_exchange(&protected_req, &mut now);
        let mac_logi_resp = Announcement::parse(&replies[0].bytes).unwrap();
        let opened_resp = phone_record_key
            .open(mac_logi_resp.protected_body.as_deref().unwrap())
            .unwrap();
        assert_eq!(
            logical::connection_response_status(&opened_resp).unwrap().0,
            0
        );

        // 6. Protected logical ACK -> receives kind-41 PortResponse
        let protected_ack = announce::wrap_protected(
            tx,
            &phone_record_key.seal(&logical::response_ack(0)).unwrap(),
        );
        let replies = primary_exchange(&protected_ack, &mut now);
        assert_eq!(replies[0].kind, Some(KIND_ENCRYPTED));
        let (env, _) = Envelope::parse(&replies[0].bytes).unwrap();
        let port_resp_plain = phone_record_key.open(&env.body[2..]).unwrap();
        let port_resp = PortResponse::decode(&port_resp_plain).unwrap();
        assert_eq!(port_resp.peer_channel, 7);
        assert_eq!(port_resp.local_channel, PROBE_CHANNEL_ID);
        assert!(port_resp.local_port != 0);

        // 7. Secondary UDP/KCP channel: SocketNegotiation -> selector 4 + TlvHandshake
        let phone_ch_sock = UdpSocket::bind("127.0.0.1:0").unwrap();
        phone_ch_sock
            .set_read_timeout(Some(Duration::from_millis(50)))
            .unwrap();
        let mac_ch_addr: SocketAddr = format!("127.0.0.1:{}", port_resp.local_port)
            .parse()
            .unwrap();
        let mut phone_ch_ep = Endpoint::new();
        let transport_key = RecordKey::new(&port_req.transport_key);

        let mut channel_pump = |outgoing: Option<&[u8]>, now: &mut u32| -> Vec<Vec<u8>> {
            *now += 10;
            if let Some(raw) = outgoing {
                send(
                    &phone_ch_sock,
                    mac_ch_addr,
                    phone_ch_ep.send_datagrams(raw, *now).unwrap(),
                )
                .unwrap();
                std::thread::sleep(Duration::from_millis(5));
            }
            link.poll_channel_socket::<SystemPasteboard>(*now, &mut trust_state, None, None);
            let mut out = Vec::new();
            loop {
                match phone_ch_sock.recv_from(&mut buf) {
                    Ok((n, _)) => {
                        for msg in phone_ch_ep.receive(&buf[..n], *now).unwrap() {
                            out.push(msg.bytes);
                        }
                        send(
                            &phone_ch_sock,
                            mac_ch_addr,
                            phone_ch_ep.flush_datagrams(*now).unwrap(),
                        )
                        .unwrap();
                    }
                    Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                        break;
                    }
                    Err(e) => panic!("{e}"),
                }
            }
            out
        };

        let neg = SocketNegotiation {
            target_channel: port_resp.local_channel,
            sync_send: true,
            mtu: DEFAULT_CHANNEL_MTU,
        }
        .encode();
        let ch_msgs = channel_pump(Some(&neg), &mut now);
        assert_eq!(ch_msgs.len(), 1);
        let neg_resp = SocketNegotiationResponse::decode(&ch_msgs[0]).unwrap();
        assert_eq!(neg_resp.channel_id, PROBE_CHANNEL_ID);

        // Wait for deferred Express TlvHandshake (~60ms)
        let mut hs_raw = None;
        for _ in 0..20 {
            std::thread::sleep(Duration::from_millis(15));
            let msgs = channel_pump(None, &mut now);
            if let Some(first) = msgs.into_iter().next() {
                hs_raw = Some(first);
                break;
            }
        }
        let hs_ch_bytes = socket_crypto::open(&transport_key, &hs_raw.unwrap()).unwrap();
        let ChannelPayload::Bytes(hs_express) = ChannelPayload::decode(&hs_ch_bytes).unwrap()
        else {
            panic!("expected ChannelPayload::Bytes");
        };
        let hs = ExpressHandshake::decode(ExpressFrame::decode(&hs_express).unwrap()).unwrap();
        assert!(hs.data_port != 0);
        assert_eq!(hs.trans_key.len(), 16);

        let send_express_from_phone = |express_raw: &[u8]| -> Vec<u8> {
            let cf = ChannelPayload::Bytes(express_raw.to_vec()).encode();
            socket_crypto::seal(&transport_key, &cf).unwrap()
        };

        let decode_express_from_mac = |raw: &[u8]| -> ExpressFrame<'static> {
            let ch = socket_crypto::open(&transport_key, raw).unwrap();
            let ChannelPayload::Bytes(eb) = ChannelPayload::decode(&ch).unwrap() else {
                panic!("expected Bytes");
            };
            let leaked: &'static [u8] = Box::leak(eb.into_boxed_slice());
            ExpressFrame::decode(leaked).unwrap()
        };

        // 8. Phone sends FileSendRequest -> Mac auto-accepts with 6-byte response
        let file_bytes: Vec<u8> = (0..(96 * 1024))
            .map(|i| u8::try_from((i * 19 + 3) % 251).unwrap())
            .collect();
        let req_pb = FileSendRequest {
            version: 1,
            device_name: "Xiaomi 16".to_owned(),
            task_id: "550e8400-e29b-41d4-a716-446655440000".to_owned(),
            thumbnail: Vec::new(),
            files: vec![FileInfo {
                name: "sunset.jpg".to_owned(),
                size: file_bytes.len() as u64,
                id: "1".to_owned(),
                hash: String::new(),
                mime_type: "image/jpeg".to_owned(),
            }],
        }
        .encode_envelope();
        let req_chunks = ByteStreamChunk::encode_all(0, &req_pb);
        let ch_msgs = channel_pump(Some(&send_express_from_phone(&req_chunks[0])), &mut now);
        assert_eq!(ch_msgs.len(), 1);
        let accept_chunk = ByteStreamChunk::decode(decode_express_from_mac(&ch_msgs[0])).unwrap();
        assert_eq!(accept_chunk.sn, 0);
        let accept_proto = FileSendProtocol::decode(&accept_chunk.data).unwrap();
        assert_eq!(accept_proto.msg_type, TYPE_SEND_REQUEST_RESPONSE);
        let accepted = FileSendRequestResponse::decode(&accept_proto.data).unwrap();
        assert_eq!(accepted.reject_reason, 0);
        assert_eq!(accepted.task_id, "550e8400-e29b-41d4-a716-446655440000");

        // 9. Phone sends StreamSend -> Mac replies StreamRcvBegin
        let stream_send_desc = StreamSend {
            reserved: 0,
            stream_id: 27,
            content_length: i64::try_from(file_bytes.len()).unwrap(),
            filename: "sunset.jpg".to_owned(),
            mime_type: "image/jpeg".to_owned(),
            extra: String::new(),
        };
        let stream_send = stream_send_desc.encode();
        let ch_msgs = channel_pump(Some(&send_express_from_phone(&stream_send)), &mut now);
        assert_eq!(ch_msgs.len(), 1);
        let begin = StreamRcvBegin::decode(decode_express_from_mac(&ch_msgs[0])).unwrap();
        assert_eq!(
            begin,
            StreamRcvBegin {
                serial: 1,
                stream_id: 27,
                mode: 2
            }
        );
        // A HyperOS sender retries the same manifest entry under a fresh
        // stream id while the first attempt is still active. That retry must
        // receive another RcvBegin, not a failure result.
        let retry_stream = StreamSend {
            stream_id: 28,
            ..stream_send_desc
        }
        .encode();
        let ch_msgs = channel_pump(Some(&send_express_from_phone(&retry_stream)), &mut now);
        assert_eq!(ch_msgs.len(), 1);
        assert_eq!(
            StreamRcvBegin::decode(decode_express_from_mac(&ch_msgs[0])).unwrap(),
            StreamRcvBegin {
                serial: 2,
                stream_id: 28,
                mode: 2
            }
        );

        // 10. Phone streams encrypted TCP streamlets over parallel connections
        let data_addr: SocketAddr = format!("127.0.0.1:{}", hs.data_port).parse().unwrap();
        let mut data_client = ExpressDataClient::connect(data_addr, &hs.trans_key, 4).unwrap();
        assert_eq!(
            data_client
                .send_stream(27, &mut file_bytes.as_slice(), 16 * 1024)
                .unwrap(),
            file_bytes.len() as u64
        );
        assert_eq!(
            data_client
                .send_stream(28, &mut file_bytes.as_slice(), 16 * 1024)
                .unwrap(),
            file_bytes.len() as u64
        );
        data_client.close();

        // Wait briefly for ExpressDataServer to finish writing & publish, then poll Mac
        let mut rcv_ends = Vec::new();
        for _ in 0..50 {
            std::thread::sleep(Duration::from_millis(20));
            for msg in channel_pump(None, &mut now) {
                rcv_ends.push(StreamRcvEnd::decode(decode_express_from_mac(&msg)).unwrap());
            }
            if [27, 28]
                .into_iter()
                .all(|stream_id| rcv_ends.iter().any(|end| end.stream_id == stream_id))
            {
                break;
            }
        }
        for stream_id in [27, 28] {
            assert!(rcv_ends.contains(&StreamRcvEnd {
                serial: if stream_id == 27 { 4 } else { 3 },
                stream_id,
                result: 1
            }));
        }
        // A retried StreamSnd for the same manifest entry must re-ack, not
        // create a second file (`sunset (1).jpg`).
        let dup_msgs = channel_pump(Some(&send_express_from_phone(&stream_send)), &mut now);
        assert!(dup_msgs.iter().any(|msg| {
            StreamRcvEnd::decode(decode_express_from_mac(msg)).unwrap()
                == StreamRcvEnd {
                    serial: 6,
                    stream_id: 27,
                    result: 1,
                }
        }));
        std::thread::sleep(Duration::from_millis(30));
        let _ = channel_pump(None, &mut now);
        assert!(!inbox.join("sunset (1).jpg").exists());

        // 11. Phone sends FileSendComplete -> receiver advances its own sn.
        let complete_pb = FileSendComplete {
            version: 1,
            task_id: "550e8400-e29b-41d4-a716-446655440000".to_owned(),
        }
        .encode_complete();
        let complete_chunks = ByteStreamChunk::encode_all(1, &complete_pb);
        let ch_msgs = channel_pump(
            Some(&send_express_from_phone(&complete_chunks[0])),
            &mut now,
        );
        assert_eq!(ch_msgs.len(), 1);
        let complete_ack = ByteStreamChunk::decode(decode_express_from_mac(&ch_msgs[0])).unwrap();
        assert_eq!(complete_ack.sn, 7);
        let complete_protocol = FileSendProtocol::decode(&complete_ack.data).unwrap();
        assert_eq!(complete_protocol.msg_type, TYPE_SEND_COMPLETE_RESPONSE);
        let complete_response = FileSendComplete::decode(&complete_protocol.data).unwrap();
        assert_eq!(complete_response.version, 1);
        assert_eq!(complete_response.task_id, "");

        // 12. Verify saved file content on disk matches byte-for-byte!
        let saved = inbox.join("sunset.jpg");
        assert_eq!(std::fs::read(&saved).unwrap(), file_bytes);
        let _ = std::fs::remove_dir_all(&inbox);
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn handles_seq2_offer_and_cached_credential_fallback_for_file_transfer() {
        let inbox = std::env::temp_dir().join(format!("mcl-seq2-recv-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&inbox);
        std::fs::create_dir_all(&inbox).unwrap();

        let mac_sock = UdpSocket::bind("127.0.0.1:0").unwrap();
        mac_sock
            .set_read_timeout(Some(Duration::from_millis(50)))
            .unwrap();
        let phone_sock = UdpSocket::bind("127.0.0.1:0").unwrap();
        phone_sock
            .set_read_timeout(Some(Duration::from_millis(50)))
            .unwrap();
        let phone_addr = phone_sock.local_addr().unwrap();

        let mut link = Link {
            endpoint: Endpoint::new(),
            remote: phone_addr,
            peer_did: "12345678".to_owned(),
            peer_account_hash: "0000".to_owned(),
            last_seen: Instant::now(),
            keepalive_enabled: false,
            last_ping: Instant::now(),
            offer: OfferStage::Idle,
            outbound_mesh: None,
            outbound_synergy: None,
            next_local_seq: 1,
            channel_sockets: Vec::new(),
            mesh: None,
            mesh_disconnected: false,
        };

        let mut phone_ep = Endpoint::new();
        let trust_state = TrustRuntimeState::new("TESTMAC2".to_owned(), String::new());
        let mut buf = [0_u8; 4096];
        let mut now = 20_u32;

        let mut pump = |payload: &[u8], now: &mut u32| -> Vec<Message> {
            *now += 10;
            let mut notif_state = NotificationRuntimeState::new(false, notification_config_path());
            let ctx = InboundContext {
                socket: &mac_sock,
                now: *now,
                local_name: "Mac",
                offer_mode: OfferMode::ReceiveFiles,
                inbox_dir: &inbox,
                synergy_staging_dir: None,
                auto_accept: true,
                identity_bundle: None,
                trust_state: &trust_state,
                on_event: None,
            };
            for dgram in phone_ep.send_datagrams(payload, *now).unwrap() {
                for msg in link.endpoint.receive(&dgram, *now).unwrap() {
                    link.handle_message::<SystemPasteboard>(&msg, &ctx, &mut notif_state, None)
                        .unwrap();
                }
            }
            let mut replies = Vec::new();
            while let Ok((n, _)) = phone_sock.recv_from(&mut buf) {
                replies.extend(phone_ep.receive(&buf[..n], *now).unwrap());
            }
            replies
        };

        let wrap_cat_body = |seq: u64, tx_id: u64, five: &[u8]| -> Vec<u8> {
            let mut body = mc_proto::pb::Encoder::new();
            body.varint(1, seq)
                .varint(2, 1)
                .varint(3, tx_id)
                .bytes(5, five);
            let mut first = mc_proto::pb::Encoder::new();
            first.bytes(1, body.as_slice());
            let mut outer = mc_proto::pb::Encoder::new();
            outer.bytes(2, first.as_slice());
            let outer = outer.into_vec();
            let mut msg = vec![announce::KIND, announce::VERSION];
            let total = 4 + outer.len();
            msg.extend_from_slice(&u16::try_from(total).unwrap_or(u16::MAX).to_be_bytes());
            msg.extend_from_slice(&outer);
            msg
        };

        // Offer with sequence = 2 (e.g. after 00150323 mesh occupied seq = 1).
        let tx = 98_765_432_u64;
        let offer_seq2 = {
            let mut service = mc_proto::pb::Encoder::new();
            service
                .varint(1, 15_000)
                .varint(2, announce::TRUST_LEVEL_EVERY_ONE)
                .varint(3, 35)
                .text(4, "com.xiaomi.hyperConnect:miLyraShareTransfer");
            let mut five = mc_proto::pb::Encoder::new();
            five.varint(1, 5).bytes(6, service.as_slice());
            wrap_cat_body(2, tx, five.as_slice())
        };
        let replies = pump(&offer_seq2, &mut now);
        assert_eq!(Announcement::parse(&replies[0].bytes).unwrap().category, 5);

        // Phone first sends a cached-credential category=6 frame without file_auth_request or account_pair.
        let cached_probe = {
            let mut five = mc_proto::pb::Encoder::new();
            five.varint(1, 6);
            wrap_cat_body(2, tx, five.as_slice())
        };
        let replies = pump(&cached_probe, &mut now);
        assert_eq!(
            Announcement::parse(&replies[0].bytes)
                .unwrap()
                .file_auth_response,
            Some(announce::FileAuthResponse::Status(203))
        );

        // Phone proceeds with ECDH key exchange, logical connection, and ACK.
        let phone_key = DeviceKey::generate();
        let phone_random = [0x4b_u8; 32];
        let replies = pump(
            &announce::build_file_key_request(&phone_random, &phone_key.public_point(), tx),
            &mut now,
        );
        let peer_pub = match Announcement::parse(&replies[0].bytes)
            .unwrap()
            .file_auth_response
        {
            Some(announce::FileAuthResponse::Key(k)) => k,
            other => panic!("expected key response, got {other:?}"),
        };
        let key = RecordKey::finish_initiator(&phone_key, &phone_random, &peer_pub).unwrap();

        let port_req = PortRequest {
            peer_channel: 9,
            transport_key: [0x55; 32],
            initiator_random: vec![0x66; 32],
        };
        let logi_req = ConnectionRequest {
            service: "com.xiaomi.hyperConnect:miLyraShareTransfer".to_owned(),
            private_data: port_req.to_user_info(0),
        }
        .encode();
        let _ = pump(
            &announce::wrap_protected(tx, &key.seal(&logi_req).unwrap()),
            &mut now,
        );
        let replies = pump(
            &announce::wrap_protected(tx, &key.seal(&logical::response_ack(0)).unwrap()),
            &mut now,
        );
        let (env, _) = Envelope::parse(&replies[0].bytes).unwrap();
        assert_eq!(
            env.body[0], 2,
            "PortResponse must route back on peer_seq=2, got {}",
            env.body[0]
        );

        // A second offer on the same primary link must immediately advance without dropping.
        let tx2 = tx + 1;
        let offer2 =
            announce::build_service_offer("com.xiaomi.hyperConnect:miLyraShareTransfer", tx2);
        let replies2 = pump(&offer2, &mut now);
        assert_eq!(Announcement::parse(&replies2[0].bytes).unwrap().category, 5);
        assert_eq!(link.channel_sockets.len(), 1);
        assert!(matches!(link.offer, OfferStage::WaitingStatus { .. }));
        let _ = std::fs::remove_dir_all(&inbox);
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn receives_file_over_reused_outbound_mesh_physical_link() {
        use mc_identity::account::uid_hash_hex;
        use mc_identity::cloud_cert::{build_ecdsa_p256_csr_der, cert3_subject_cn, der_to_pem};
        use mc_proto::did::DidLong;
        use std::sync::Arc;
        use std::sync::atomic::AtomicBool;
        use std::sync::mpsc;

        fn test_bundle(user_id: &str, did_text: &str) -> IdentityCertBundle {
            let key = DeviceKey::generate();
            let did = DidLong::parse(did_text).unwrap();
            let cn = cert3_subject_cn(&did, user_id, 14);
            let der = build_ecdsa_p256_csr_der(&key, &cn).unwrap();
            let cert_pem = der_to_pem(&der, "CERTIFICATE");
            let mut private_key_hex = String::with_capacity(64);
            for b in key.scalar() {
                let _ = write!(&mut private_key_hex, "{b:02x}");
            }
            IdentityCertBundle {
                user_id: user_id.to_owned(),
                uid_hash_hex: uid_hash_hex(user_id),
                did_long: did.to_text(),
                did_short: did.short().to_text(),
                uni_did: "reuse-test-unidid".to_owned(),
                device_type: u32::from(mc_proto::platform::default_lyra_device_type()),
                private_key_hex,
                cert2_pem: cert_pem.clone(),
                cert3_pem: cert_pem,
                enrolled_at_unix: 1_700_000_000,
            }
        }

        let inbox = std::env::temp_dir().join(format!("mcl-mesh-reuse-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&inbox);
        std::fs::create_dir_all(&inbox).unwrap();

        let mac_bundle = test_bundle("88001122", "53CA9587");
        let phone_bundle = test_bundle("88001122", "9160C327");
        let mac_did = mac_bundle.parsed_did_short().unwrap();

        let mac_sock = UdpSocket::bind("127.0.0.1:0").unwrap();
        mac_sock
            .set_read_timeout(Some(Duration::from_millis(20)))
            .unwrap();
        let mac_addr = mac_sock.local_addr().unwrap();

        let phone_sock = UdpSocket::bind("127.0.0.1:0").unwrap();
        phone_sock
            .set_read_timeout(Some(Duration::from_millis(50)))
            .unwrap();
        let phone_addr = phone_sock.local_addr().unwrap();

        let (cmd_tx, cmd_rx) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_mac = Arc::clone(&stop);
        let inbox_mac = inbox.clone();

        let mac_thread = std::thread::spawn(move || {
            let options = ReceiveOptions {
                template: None,
                identity: mac_did,
                name: "MiConnectLite Mac",
                phone: None,
                port: 0,
                duration: Some(Duration::from_secs(15)),
                offer_mode: OfferMode::ReceiveFiles,
                inbox_dir: inbox_mac,
                auto_accept: true,
                clipboard: true,
                external_clipboard: true,
                notification_sync: false,
                discoverable_by_everyone: false,
                identity_bundle: Some(mac_bundle),
            };
            let mut bridge =
                ClipboardBridge::new(mac_did.to_text(), NoopPasteboard::new()).unwrap();
            run_udp_loop_with_clipboard_and_events(
                &mac_sock,
                None,
                &options,
                Some(&mut bridge),
                &stop_mac,
                Some(&cmd_rx),
                None,
            )
            .unwrap()
        });

        // Step 1: Mac initiates outbound 00150323 Mesh on its single UDP socket.
        cmd_tx
            .send(ServiceCommand::ConnectMesh(phone_addr))
            .unwrap();

        let mut phone_ep = Endpoint::new();
        let mut buf = [0_u8; 4096];
        let mut now = 10_u32;

        let mut next_phone_msg = |ep: &mut Endpoint, now: &mut u32| -> Message {
            for _ in 0..100 {
                *now += 5;
                if let Ok((n, _)) = phone_sock.recv_from(&mut buf) {
                    let msgs = ep.receive(&buf[..n], *now).unwrap();
                    send(&phone_sock, mac_addr, ep.flush_datagrams(*now).unwrap()).unwrap();
                    if let Some(first) = msgs.into_iter().next() {
                        return first;
                    }
                }
            }
            panic!("timed out waiting for Mac packet");
        };

        // Phone answers Mac's Hello
        let mac_hello = next_phone_msg(&mut phone_ep, &mut now);
        assert!(Hello::parse(&mac_hello.bytes).is_ok());
        send(
            &phone_sock,
            mac_addr,
            phone_ep
                .send_datagrams(
                    &HelloRole::Responder
                        .build(
                            phone_bundle.parsed_did_short().unwrap(),
                            "Xiaomi 16",
                            &phone_bundle.uid_hash_hex,
                        )
                        .to_bytes(),
                    now,
                )
                .unwrap(),
        )
        .unwrap();

        // Phone completes 00150323 AccountPairHandshake + Logical + SyncFrame
        let mesh_offer_msg = next_phone_msg(&mut phone_ep, &mut now);
        let mesh_offer = Announcement::parse(&mesh_offer_msg.bytes).unwrap();
        let mesh_tx = mesh_offer.sent_at;
        let uid_feat = mc_identity::account_pair::build_uid_feature(&phone_bundle.user_id);
        send(
            &phone_sock,
            mac_addr,
            phone_ep
                .send_datagrams(
                    &announce::build_offer_ack_with_trust(
                        mesh_tx,
                        announce::TRUST_LEVEL_SAME_ACCOUNT,
                        Some(&uid_feat),
                    ),
                    now,
                )
                .unwrap(),
        )
        .unwrap();

        let client_notify_msg = next_phone_msg(&mut phone_ep, &mut now);
        let client_notify = Announcement::parse(&client_notify_msg.bytes).unwrap();
        let Some(AccountPairMessage::ClientNotify(client_km)) = client_notify.account_pair else {
            panic!("expected ClientNotify");
        };
        let (responder, server_km, enc_cred) =
            AccountPairResponder::respond_client_notify(&phone_bundle, &client_km).unwrap();
        send(
            &phone_sock,
            mac_addr,
            phone_ep
                .send_datagrams(
                    &announce::build_account_server_notify(
                        &server_km.random,
                        &server_km.point,
                        &enc_cred,
                        mesh_tx,
                    ),
                    now,
                )
                .unwrap(),
        )
        .unwrap();

        let client_fin_msg = next_phone_msg(&mut phone_ep, &mut now);
        let client_fin = Announcement::parse(&client_fin_msg.bytes).unwrap();
        let Some(AccountPairMessage::ClientFinished { encrypted_cred, .. }) =
            client_fin.account_pair
        else {
            panic!("expected ClientFinished");
        };
        let (proof, mesh_key, _) = responder.finish_client_finished(&encrypted_cred).unwrap();
        send(
            &phone_sock,
            mac_addr,
            phone_ep
                .send_datagrams(
                    &announce::build_account_server_finished(&proof, mesh_tx),
                    now,
                )
                .unwrap(),
        )
        .unwrap();

        let logi_req_msg = next_phone_msg(&mut phone_ep, &mut now);
        let logi_req_ann = Announcement::parse(&logi_req_msg.bytes).unwrap();
        let _ = mesh_key
            .open(logi_req_ann.protected_body.as_deref().unwrap())
            .unwrap();
        send(
            &phone_sock,
            mac_addr,
            phone_ep
                .send_datagrams(
                    &announce::wrap_protected(
                        mesh_tx,
                        &mesh_key
                            .seal(&logical::connection_response(0, &[]))
                            .unwrap(),
                    ),
                    now,
                )
                .unwrap(),
        )
        .unwrap();

        let _logi_ack = next_phone_msg(&mut phone_ep, &mut now);
        // Every platform retires a stale cached device entry first, then
        // registers 14.
        let offline_msg = next_phone_msg(&mut phone_ep, &mut now);
        assert_eq!(offline_msg.kind, Some(KIND_ENCRYPTED));
        let (offline_env, _) = Envelope::parse(&offline_msg.bytes).unwrap();
        let offline_plain =
            crate::native_send::decode_kind41_payload(&mesh_key, &offline_env.body).unwrap();
        assert_eq!(offline_plain[0], 0);
        let offline_outer = mc_proto::pb::decode(&offline_plain[1..]).unwrap();
        assert_eq!(
            mc_proto::pb::varint(&offline_outer, 1),
            Some(3),
            "expected ChangeNotifyFrame(DEVICE_OFFLINE) before SyncFrame"
        );
        let sync_frame_msg = next_phone_msg(&mut phone_ep, &mut now);
        assert_eq!(sync_frame_msg.kind, Some(KIND_ENCRYPTED));
        let (sync_env, _) = Envelope::parse(&sync_frame_msg.bytes).unwrap();
        let sync_plain =
            crate::native_send::decode_kind41_payload(&mesh_key, &sync_env.body).unwrap();
        assert_eq!(sync_plain[0], 0);
        let sync_outer = mc_proto::pb::decode(&sync_plain[1..]).unwrap();
        assert_eq!(mc_proto::pb::varint(&sync_outer, 1), Some(1));
        let sync_inner =
            mc_proto::pb::decode(mc_proto::pb::bytes(&sync_outer, 5).unwrap()).unwrap();
        let dev_fields =
            mc_proto::pb::decode(mc_proto::pb::bytes(&sync_inner, 2).unwrap()).unwrap();
        assert_eq!(
            mc_proto::pb::varint(&dev_fields, 2),
            Some(u64::from(mc_proto::platform::lyra_device_type()))
        );

        // Step 2: Phone REUSES this exact physical connection (no new Hello!) to offer miLyraShareTransfer!
        let file_tx = 555_666_777_u64;
        let file_offer =
            announce::build_service_offer("com.xiaomi.hyperConnect:miLyraShareTransfer", file_tx);
        send(
            &phone_sock,
            mac_addr,
            phone_ep.send_datagrams(&file_offer, now).unwrap(),
        )
        .unwrap();
        let file_offer_ack = next_phone_msg(&mut phone_ep, &mut now);
        assert_eq!(
            Announcement::parse(&file_offer_ack.bytes).unwrap().category,
            5
        );

        let file_key = DeviceKey::generate();
        let file_random = [0x77_u8; 32];
        send(
            &phone_sock,
            mac_addr,
            phone_ep
                .send_datagrams(
                    &announce::build_file_key_request(
                        &file_random,
                        &file_key.public_point(),
                        file_tx,
                    ),
                    now,
                )
                .unwrap(),
        )
        .unwrap();
        let key_resp = Announcement::parse(&next_phone_msg(&mut phone_ep, &mut now).bytes).unwrap();
        let Some(announce::FileAuthResponse::Key(peer_pub)) = key_resp.file_auth_response else {
            panic!("expected file key response");
        };
        let file_record_key =
            RecordKey::finish_initiator(&file_key, &file_random, &peer_pub).unwrap();

        let port_req = PortRequest {
            peer_channel: 11,
            transport_key: [0x3b; 32],
            initiator_random: vec![0x4c; 32],
        };
        let req_bytes = ConnectionRequest {
            service: "com.xiaomi.hyperConnect:miLyraShareTransfer".to_owned(),
            private_data: port_req.to_user_info(0),
        }
        .encode();
        send(
            &phone_sock,
            mac_addr,
            phone_ep
                .send_datagrams(
                    &announce::wrap_protected(file_tx, &file_record_key.seal(&req_bytes).unwrap()),
                    now,
                )
                .unwrap(),
        )
        .unwrap();
        let _logi_resp = next_phone_msg(&mut phone_ep, &mut now);
        send(
            &phone_sock,
            mac_addr,
            phone_ep
                .send_datagrams(
                    &announce::wrap_protected(
                        file_tx,
                        &file_record_key.seal(&logical::response_ack(0)).unwrap(),
                    ),
                    now,
                )
                .unwrap(),
        )
        .unwrap();
        let port_resp_msg = next_phone_msg(&mut phone_ep, &mut now);
        assert_eq!(port_resp_msg.kind, Some(KIND_ENCRYPTED));

        stop.store(true, Ordering::Relaxed);
        let summary = mac_thread.join().unwrap();
        assert_eq!(summary.greeted, 0);
        assert!(summary.control >= 3);
        let _ = std::fs::remove_dir_all(&inbox);
    }

    #[test]
    fn notification_batches_merge_recent_and_count_each_confirmation_once() {
        let cfg = NotificationSubscriptionConfig::from_json_str(
            r#"{"include_recent_apps":true,"apps":[{"package":"app.0"},{"package":"system.app"},"invalid pkg"]}"#,
        )
        .unwrap();
        let recent = (0..NOTIFICATION_BATCH).map(|i| format!("app.{i}"));
        let packages = cfg.merged_packages(recent);
        assert_eq!(packages.len(), NOTIFICATION_BATCH + 1);
        let mut sub = Subscription {
            packages,
            ..Subscription::default()
        };
        let result = |name: &str| AppSubscriptionResult {
            package_name: name.to_owned(),
            result_code: 1,
            reason: String::new(),
        };
        let mut first: Vec<_> = sub.current().iter().map(|name| result(name)).collect();
        first.push(first[0].clone());
        first[1].result_code = -20001;
        assert_eq!(
            sub.acknowledge(1, &first),
            Some(NotificationSyncState::Subscribing)
        );
        assert_eq!(sub.acknowledge(1, &first), None);
        assert_eq!(sub.current(), &[format!("app.{}", NOTIFICATION_BATCH - 1)]);
        assert_eq!(
            sub.acknowledge(1, &[result(&format!("app.{}", NOTIFICATION_BATCH - 1))]),
            Some(NotificationSyncState::Active {
                subscribed_count: NOTIFICATION_BATCH
            })
        );
        assert_eq!(sub.current(), Vec::<String>::new());
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn outbound_mesh_subscribes_and_receives_lockscreen_notification() {
        use mc_core::notification::{PhoneNotification, encode_notification_post};
        use mc_identity::account::uid_hash_hex;
        use mc_identity::cloud_cert::{
            IdentityCertBundle, build_ecdsa_p256_csr_der, cert3_subject_cn, der_to_pem,
        };
        use mc_proto::did::DidLong;
        use std::sync::{Arc, Mutex, atomic::AtomicBool, mpsc};

        fn test_bundle(user_id: &str, did_text: &str) -> IdentityCertBundle {
            let key = DeviceKey::generate();
            let did = DidLong::parse(did_text).unwrap();
            let cn = if did_text == "PhnNotif" {
                use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
                use sha2::{Digest as _, Sha256};
                let subject = URL_SAFE_NO_PAD.encode([42; 32]);
                let hash = URL_SAFE_NO_PAD.encode(Sha256::digest(format!("{subject}{user_id}")));
                format!("lyra.{hash}.{subject}.1")
            } else {
                cert3_subject_cn(&did, user_id, 14)
            };
            let der = build_ecdsa_p256_csr_der(&key, &cn).unwrap();
            let cert_pem = der_to_pem(&der, "CERTIFICATE");
            let mut private_key_hex = String::with_capacity(64);
            for b in key.scalar() {
                let _ = write!(&mut private_key_hex, "{b:02x}");
            }
            IdentityCertBundle {
                user_id: user_id.to_owned(),
                uid_hash_hex: uid_hash_hex(user_id),
                did_long: did.to_text(),
                did_short: did.short().to_text(),
                uni_did: "notif-test-unidid".to_owned(),
                device_type: u32::from(mc_proto::platform::default_lyra_device_type()),
                private_key_hex,
                cert2_pem: cert_pem.clone(),
                cert3_pem: cert_pem,
                enrolled_at_unix: 1_700_000_000,
            }
        }

        let mac_bundle = test_bundle("100001", "MacNotif");
        let phone_bundle = test_bundle("100001", "PhnNotif");
        let mac_did = DidShort::parse(&mac_bundle.did_short).unwrap();
        let phone_did = DidShort::parse(&phone_bundle.did_short).unwrap();

        let mac_sock = UdpSocket::bind("127.0.0.1:0").unwrap();
        mac_sock
            .set_read_timeout(Some(Duration::from_millis(20)))
            .unwrap();
        let phone_sock = UdpSocket::bind("127.0.0.1:0").unwrap();
        phone_sock
            .set_read_timeout(Some(Duration::from_millis(50)))
            .unwrap();
        let phone_addr = phone_sock.local_addr().unwrap();

        let stop = Arc::new(AtomicBool::new(false));
        let stop_mac = Arc::clone(&stop);
        let (cmd_tx, cmd_rx) = mpsc::channel();
        let events: Arc<Mutex<Vec<crate::NativeEvent>>> = Arc::new(Mutex::new(Vec::new()));
        let events_mac = Arc::clone(&events);

        let temp_cfg_dir =
            std::env::temp_dir().join(format!("mcl-notif-loop-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&temp_cfg_dir);
        std::fs::create_dir_all(&temp_cfg_dir).unwrap();
        let temp_cfg_path = temp_cfg_dir.join(NOTIFICATION_CONFIG_FILENAME);
        std::fs::write(
            &temp_cfg_path,
            r#"{"auto_copy_verify_code":true,"include_recent_apps":false,"apps":["com.tencent.mm","com.android.mms"]}"#,
        )
        .unwrap();
        let cfg_path_mac = temp_cfg_path.clone();

        let mac_thread = std::thread::spawn(move || {
            let options = ReceiveOptions {
                template: None,
                identity: mac_did,
                name: "Test Computer",
                phone: None,
                port: 0,
                duration: Some(Duration::from_secs(12)),
                offer_mode: OfferMode::ReceiveFiles,
                inbox_dir: std::env::temp_dir(),
                auto_accept: true,
                clipboard: false,
                external_clipboard: false,
                notification_sync: true,
                discoverable_by_everyone: false,
                identity_bundle: Some(mac_bundle),
            };

            let cb = move |ev: crate::NativeEvent| {
                events_mac.lock().unwrap().push(ev);
            };
            run_receiver(
                &mac_sock,
                None,
                &options,
                None::<&mut ClipboardBridge<NoopPasteboard>>,
                &stop_mac,
                Some(&cmd_rx),
                Some(&cb),
                &cfg_path_mac,
                query_notification_apps,
            )
            .unwrap()
        });

        cmd_tx
            .send(ServiceCommand::ConnectMesh(phone_addr))
            .unwrap();

        let mut phone_ep = Endpoint::new();
        let mut buf = [0_u8; 4096];
        let mut now = 10_u32;
        let mut pending: std::collections::VecDeque<Message> = std::collections::VecDeque::new();

        // 1. Hello from Mac -> Reply Hello from Phone.
        let hello_deadline = Instant::now() + Duration::from_secs(5);
        let (n, mac_addr) = loop {
            assert!(
                Instant::now() < hello_deadline,
                "timed out waiting for Mac Hello"
            );
            match phone_sock.recv_from(&mut buf) {
                Ok(v) => break v,
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                    now += 20;
                }
                Err(e) => panic!("{e}"),
            }
        };
        let hello_msgs = phone_ep.receive(&buf[..n], now).unwrap();
        assert!(hello_msgs.iter().any(|m| Hello::parse(&m.bytes).is_ok()));
        let hello_resp =
            HelloRole::Responder.build(phone_did, "Xiaomi 16", &phone_bundle.uid_hash_hex);
        send(
            &phone_sock,
            mac_addr,
            phone_ep
                .send_datagrams(&hello_resp.to_bytes(), now)
                .unwrap(),
        )
        .unwrap();

        let mut next_msg = |ep: &mut Endpoint, clock: &mut u32| -> Message {
            if let Some(queued) = pending.pop_front() {
                return queued;
            }
            let deadline = Instant::now() + Duration::from_secs(5);
            while Instant::now() < deadline {
                *clock += 10;
                let _ = send(&phone_sock, mac_addr, ep.flush_datagrams(*clock).unwrap());
                match phone_sock.recv_from(&mut buf) {
                    Ok((len, _)) => {
                        let msgs = ep.receive(&buf[..len], *clock).unwrap();
                        let _ = send(&phone_sock, mac_addr, ep.flush_datagrams(*clock).unwrap());
                        for m in msgs {
                            if m.keepalive_body().is_none() {
                                pending.push_back(m);
                            }
                        }
                        if let Some(queued) = pending.pop_front() {
                            return queued;
                        }
                    }
                    Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
                    Err(e) => panic!("{e}"),
                }
            }
            panic!("timed out waiting for Mac packet");
        };

        // 2. 00150323 same-account mutual auth & logical connection.
        let offer_msg = next_msg(&mut phone_ep, &mut now);
        let offer = Announcement::parse(&offer_msg.bytes).unwrap();
        let tx = offer.sent_at;
        let uid_feat = mc_identity::account_pair::build_uid_feature(&phone_bundle.user_id);
        send(
            &phone_sock,
            mac_addr,
            phone_ep
                .send_datagrams(
                    &announce::build_offer_ack_with_trust(
                        tx,
                        announce::TRUST_LEVEL_SAME_ACCOUNT,
                        Some(&uid_feat),
                    ),
                    now,
                )
                .unwrap(),
        )
        .unwrap();
        let cn_msg = next_msg(&mut phone_ep, &mut now);
        let cn = Announcement::parse(&cn_msg.bytes).unwrap();
        let Some(AccountPairMessage::ClientNotify(km)) = cn.account_pair else {
            panic!("expected ClientNotify");
        };
        let (responder, srv_km, enc_cred) =
            AccountPairResponder::respond_client_notify(&phone_bundle, &km).unwrap();
        send(
            &phone_sock,
            mac_addr,
            phone_ep
                .send_datagrams(
                    &announce::build_account_server_notify(
                        &srv_km.random,
                        &srv_km.point,
                        &enc_cred,
                        tx,
                    ),
                    now,
                )
                .unwrap(),
        )
        .unwrap();
        let finished_msg = next_msg(&mut phone_ep, &mut now);
        let cf = Announcement::parse(&finished_msg.bytes).unwrap();
        let Some(AccountPairMessage::ClientFinished { encrypted_cred, .. }) = cf.account_pair
        else {
            panic!("expected ClientFinished");
        };
        let (proof, record_key, _) = responder.finish_client_finished(&encrypted_cred).unwrap();
        send(
            &phone_sock,
            mac_addr,
            phone_ep
                .send_datagrams(&announce::build_account_server_finished(&proof, tx), now)
                .unwrap(),
        )
        .unwrap();
        let _logi_req = next_msg(&mut phone_ep, &mut now);
        let resp_ct = record_key
            .seal(&logical::connection_response(0, &[]))
            .unwrap();
        send(
            &phone_sock,
            mac_addr,
            phone_ep
                .send_datagrams(&announce::wrap_protected(tx, &resp_ct), now)
                .unwrap(),
        )
        .unwrap();
        let _logi_ack = next_msg(&mut phone_ep, &mut now);

        // 3. Receive SyncFrame (verify TYPE_PAD=2 & NotificationTrans) and reply ReplySyncFrame.
        // Every platform retires any cached device entry first; notification
        // sync still advertises TYPE_PAD so the phone routes notifications over LAN.
        let offline_msg = next_msg(&mut phone_ep, &mut now);
        assert_eq!(offline_msg.kind, Some(KIND_ENCRYPTED));
        let (offline_env, _) = Envelope::parse(&offline_msg.bytes).unwrap();
        let offline_plain =
            crate::native_send::decode_kind41_payload(&record_key, &offline_env.body).unwrap();
        assert_eq!(offline_plain[0], 0);
        let offline_outer = mc_proto::pb::decode(&offline_plain[1..]).unwrap();
        assert_eq!(
            mc_proto::pb::varint(&offline_outer, 1),
            Some(3),
            "expected ChangeNotifyFrame(DEVICE_OFFLINE) before SyncFrame"
        );
        let sync_msg = next_msg(&mut phone_ep, &mut now);
        assert_eq!(sync_msg.kind, Some(KIND_ENCRYPTED));
        let (sync_env, _) = Envelope::parse(&sync_msg.bytes).unwrap();
        let sync_plain =
            crate::native_send::decode_kind41_payload(&record_key, &sync_env.body).unwrap();
        assert_eq!(sync_plain[0], 0);
        let sync_outer = mc_proto::pb::decode(&sync_plain[1..]).unwrap();
        let sync_inner =
            mc_proto::pb::decode(mc_proto::pb::bytes(&sync_outer, 5).unwrap()).unwrap();
        let dev_fields =
            mc_proto::pb::decode(mc_proto::pb::bytes(&sync_inner, 2).unwrap()).unwrap();
        assert_eq!(
            mc_proto::pb::varint(&dev_fields, 2),
            Some(u64::from(mc_proto::discovery::TYPE_PAD))
        );
        // A phone SyncFrame arriving on the live mesh must get one direct
        // ReplySyncFrame. Sending DEVICE_OFFLINE before every reply made the
        // phone drop the registration and abandon in-flight shares.
        let phone_sync = crate::native_send::build_mesh_sync_frame_with_options(
            "Xiaomi 16",
            &phone_bundle,
            false,
        );
        let mut phone_sync_body = vec![1, 1];
        phone_sync_body.extend_from_slice(&record_key.seal(&phone_sync).unwrap());
        send(
            &phone_sock,
            mac_addr,
            phone_ep
                .send_datagrams(
                    &Envelope::new(KIND_ENCRYPTED, phone_sync_body).to_vec(),
                    now,
                )
                .unwrap(),
        )
        .unwrap();
        let reply_msg = next_msg(&mut phone_ep, &mut now);
        assert_eq!(reply_msg.kind, Some(KIND_ENCRYPTED));
        let (reply_env, _) = Envelope::parse(&reply_msg.bytes).unwrap();
        let reply_plain =
            crate::native_send::decode_kind41_payload(&record_key, &reply_env.body).unwrap();
        assert_eq!(reply_plain[0], 0);
        let reply_outer = mc_proto::pb::decode(&reply_plain[1..]).unwrap();
        assert_eq!(
            mc_proto::pb::varint(&reply_outer, 1),
            Some(2),
            "the first reply must be ReplySyncFrame, not DEVICE_OFFLINE"
        );
        let reply_inner =
            mc_proto::pb::decode(mc_proto::pb::bytes(&reply_outer, 6).unwrap()).unwrap();
        assert_eq!(
            mc_proto::pb::varint(&reply_inner, 1),
            None,
            "ReplySyncFrame field 1 (ret_code) must be 0 (omitted in proto3)"
        );
        assert_eq!(
            mc_proto::pb::varint(&reply_inner, 2),
            Some(1),
            "ReplySyncFrame field 2 (sync_type) must be 1"
        );
        let reply_dev =
            mc_proto::pb::decode(mc_proto::pb::bytes(&reply_inner, 3).unwrap()).unwrap();
        assert_eq!(
            mc_proto::pb::varint(&reply_dev, 2),
            Some(u64::from(mc_proto::discovery::TYPE_PAD)),
            "mirror/reply frames must not overwrite the live TYPE_PAD notification identity"
        );
        let reply_sync =
            crate::native_send::build_mesh_reply_sync_frame("Xiaomi 16", &phone_bundle);
        let mut reply_body = vec![1, 1];
        reply_body.extend_from_slice(&record_key.seal(&reply_sync).unwrap());
        send(
            &phone_sock,
            mac_addr,
            phone_ep
                .send_datagrams(&Envelope::new(KIND_ENCRYPTED, reply_body).to_vec(), now)
                .unwrap(),
        )
        .unwrap();

        // 4. Receive Mac's `notifi_trans` `sub` request and reply `sub_callback` code=1.
        let sub_msg = next_msg(&mut phone_ep, &mut now);
        assert_eq!(sub_msg.kind, Some(KIND_ENCRYPTED));
        let (sub_env, _) = Envelope::parse(&sub_msg.bytes).unwrap();
        let sub_plain =
            crate::native_send::decode_kind41_payload(&record_key, &sub_env.body).unwrap();
        let items = decode_topics(&sub_plain).unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].topic_name, TOPIC_NOTIFI_TRANS);
        let sub_json: serde_json::Value = serde_json::from_slice(&items[0].extend).unwrap();
        assert_eq!(sub_json["className"], "noti_trans");
        assert_eq!(sub_json["methodName"], "sub");
        assert_eq!(
            sub_json["data"]["app_list"][0]["packageName"],
            "com.tencent.mm"
        );
        assert_eq!(
            sub_json["data"]["app_list"][1]["packageName"],
            "com.android.mms"
        );
        let route = format!("\x08{}\x01\x08{}", mac_did.to_text(), phone_did.to_text());
        assert!(
            sub_plain
                .windows(route.len())
                .any(|w| w == route.as_bytes())
        );

        let sub_cb = br#"{"className":"sub_callback","methodName":"sub_callback","data":{"code":1,"result":[{"appInfo":{"packageName":"com.tencent.mm"},"resultCode":1,"reason":""},{"appInfo":{"packageName":"com.android.mms"},"resultCode":1,"reason":""}]}}"#;
        let pending =
            br#"{"className":"sub_callback","methodName":"sub_callback","data":{"code":-2}}"#;
        let query_cb = br#"{"className":"query_callback","methodName":"query_callback","data":{"code":1,"result":[{"packageName":"com.tencent.mm"},{"packageName":"com.android.mms"},{"packageName":"com.omarea.vtools"}]}}"#;

        let send_topic = |phone_ep: &mut Endpoint, seq: u8, payload: &[u8], now: u32| {
            let post_payload = mc_proto::message_center::encode_dynamic_topic(
                TOPIC_NOTIFI_TRANS,
                seq,
                &[0x00],
                payload,
            );
            let mut post_body = vec![1, 1];
            post_body.extend_from_slice(&record_key.seal(&post_payload).unwrap());
            send(
                &phone_sock,
                mac_addr,
                phone_ep
                    .send_datagrams(&Envelope::new(KIND_ENCRYPTED, post_body).to_vec(), now)
                    .unwrap(),
            )
            .unwrap();
        };

        // 5. Push a lock-screen notification (twice to verify deduplication), an unlisted app, plus an SMS OTP.
        let mut post = PhoneNotification {
            message_number: 1,
            sender_device_id: phone_bundle.did_short.clone(),
            target_device_id: mac_did.to_text(),
            package_name: "com.tencent.mm".into(),
            notification_id: 77,
            device_name: "Xiaomi 16".into(),
            notification_key: "0|com.tencent.mm|77|null|1000".into(),
            category: Some("msg".into()),
            title: "Alice".into(),
            content: "锁屏消息测试".into(),
            timestamp: 1_797_152_165_181,
            verify_code: None,
            focus_param: None,
        };
        let valid = encode_notification_post(&post);
        post.title = "before approval".into();
        let before_approval = encode_notification_post(&post);
        post.sender_device_id = "FFFFFFFF".into();
        post.title = "wrong sender".into();
        let wrong_sender = encode_notification_post(&post);
        post.sender_device_id = phone_did.to_text();
        post.package_name = "org.example.unlisted".into();
        post.title = "Other app".into();
        let other_package = encode_notification_post(&post);
        post.package_name = "com.android.mms".into();
        post.notification_key = "0|com.android.mms|78|null|1000".into();
        post.title = "【支付宝】".into();
        post.content = "您的验证码是 654321，5分钟内有效。".into();
        let sms_otp = encode_notification_post(&post);

        // First trigger awaiting permission (-2), confirm pre-approval drop, then approve sub.
        send_topic(&mut phone_ep, 1, pending, now);
        send_topic(&mut phone_ep, 2, &before_approval, now);
        send_topic(&mut phone_ep, 3, sub_cb, now);

        // Mac should query current phone subscriptions to reconcile stale entries.
        let query_msg = next_msg(&mut phone_ep, &mut now);
        assert_eq!(query_msg.kind, Some(KIND_ENCRYPTED));
        let (query_env, _) = Envelope::parse(&query_msg.bytes).unwrap();
        let query_plain =
            crate::native_send::decode_kind41_payload(&record_key, &query_env.body).unwrap();
        let query_items = decode_topics(&query_plain).unwrap();
        assert_eq!(query_items.len(), 1);
        assert_eq!(query_items[0].topic_name, TOPIC_NOTIFI_TRANS);
        let query_json: serde_json::Value = serde_json::from_slice(&query_items[0].extend).unwrap();
        assert_eq!(query_json["className"], "noti_trans");
        assert_eq!(query_json["methodName"], "query");

        // Phone reports a stale previously-subscribed app (`com.omarea.vtools`).
        send_topic(&mut phone_ep, 4, query_cb, now);
        let unsub_stale_msg = next_msg(&mut phone_ep, &mut now);
        let (unsub_stale_env, _) = Envelope::parse(&unsub_stale_msg.bytes).unwrap();
        let unsub_stale_plain =
            crate::native_send::decode_kind41_payload(&record_key, &unsub_stale_env.body).unwrap();
        let unsub_stale_items = decode_topics(&unsub_stale_plain).unwrap();
        let unsub_stale_json: serde_json::Value =
            serde_json::from_slice(&unsub_stale_items[0].extend).unwrap();
        assert_eq!(unsub_stale_json["methodName"], "un_sub");
        assert_eq!(
            unsub_stale_json["data"]["app_list"],
            serde_json::json!([{"packageName": "com.omarea.vtools"}])
        );

        // Push wrong-sender, unlisted app, duplicate WeChat, and SMS OTP.
        for (seq, payload) in [
            (5, wrong_sender.as_slice()),
            (6, other_package.as_slice()),
            (7, valid.as_slice()),
            (8, valid.as_slice()),
            (9, sms_otp.as_slice()),
        ] {
            send_topic(&mut phone_ep, seq, payload, now);
        }

        // Mac should drop `org.example.unlisted` locally AND send a reactive `un_sub`.
        let reactive_unsub_msg = next_msg(&mut phone_ep, &mut now);
        let (reactive_env, _) = Envelope::parse(&reactive_unsub_msg.bytes).unwrap();
        let reactive_plain =
            crate::native_send::decode_kind41_payload(&record_key, &reactive_env.body).unwrap();
        let reactive_items = decode_topics(&reactive_plain).unwrap();
        let reactive_json: serde_json::Value =
            serde_json::from_slice(&reactive_items[0].extend).unwrap();
        assert_eq!(reactive_json["methodName"], "un_sub");
        assert_eq!(
            reactive_json["data"]["app_list"],
            serde_json::json!([{"packageName": "org.example.unlisted"}])
        );

        // Wait until Mac records the SMS verification code notification event.
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            now += 20;
            let _ = send(
                &phone_sock,
                mac_addr,
                phone_ep.flush_datagrams(now).unwrap(),
            );
            if events.lock().unwrap().iter().any(|ev| {
                matches!(
                    ev,
                    crate::NativeEvent::PhoneNotificationReceived {
                        package_name,
                        app_name,
                        verify_code,
                        ..
                    } if package_name == "com.android.mms"
                        && app_name == "短信"
                        && verify_code.as_deref() == Some("654321")
                )
            }) {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }

        stop.store(true, Ordering::Relaxed);
        let _ = mac_thread.join().unwrap();
        let _ = std::fs::remove_dir_all(&temp_cfg_dir);

        let captured = events.lock().unwrap();
        let notif_events: Vec<_> = captured
            .iter()
            .filter(|ev| matches!(ev, crate::NativeEvent::PhoneNotificationReceived { .. }))
            .collect();
        assert!(captured.iter().any(|ev| matches!(ev,
            crate::NativeEvent::NotificationSyncStateChanged {state, ..} if state == "awaiting_phone_permission"
        )));
        assert_eq!(
            notif_events.len(),
            2,
            "expected only subscribed wechat and sms otp without unlisted or duplicates"
        );
        assert!(
            matches!(notif_events[0], crate::NativeEvent::PhoneNotificationReceived {peer_did, app_name, title, ..} if peer_did == &phone_did.to_text() && app_name == "微信" && title == "Alice")
        );
        assert!(
            matches!(notif_events[1], crate::NativeEvent::PhoneNotificationReceived {app_name, verify_code, ..} if app_name == "短信" && verify_code.as_deref() == Some("654321"))
        );
        assert!(captured.iter().any(|ev| {
            matches!(
                ev,
                crate::NativeEvent::NotificationSyncStateChanged {
                    state,
                    subscribed_count: 2,
                    ..
                } if state == "active"
            )
        }));
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn synergy_channel_streams_multi_chunk_file_over_loopback_udp() {
        let temp_root = std::env::temp_dir().join(format!(
            "mcl-synergy-loopback-{}-{}",
            std::process::id(),
            crate::now_millis()
        ));
        let inbox_dir = temp_root.join("inbox");
        std::fs::create_dir_all(&inbox_dir).unwrap();
        let src_path = temp_root.join("sample_photo.jpg");
        let payload: Vec<u8> = (0..150_000_u32)
            .map(|i| u8::try_from((i.wrapping_mul(31) ^ (i >> 5)) & 0xff).unwrap())
            .collect();
        std::fs::write(&src_path, &payload).unwrap();

        let transport_key_bytes = [0x5a_u8; 32];
        let server_sock = UdpSocket::bind("127.0.0.1:0").unwrap();
        server_sock.set_nonblocking(true).unwrap();
        let server_port = server_sock.local_addr().unwrap().port();
        let mut ch = ChannelSocket {
            socket: server_sock,
            endpoint: Endpoint::new(),
            transport_key: RecordKey::new(&transport_key_bytes),
            remote: None,
            service_kind: ServiceKind::Synergy,
            logical_tx: 0,
            local_seq: 0,
            peer_seq: 0,
            negotiated: false,
            pending_handshake_at: None,
            peer_mtu: usize::try_from(DEFAULT_CHANNEL_MTU).unwrap_or(65_280),
            file_policy: IncomingFilePolicy::Disabled,
            pending_file_offer: None,
            inbox_dir: inbox_dir.clone(),
            reassembler: FragmentReassembler::new(),
            byte_stream: ByteStreamReassembler::new(),
            next_control_serial: 0,
            express_server: None,
            received_files: Vec::new(),
            completed_tasks: 0,
            transfer_manifest: None,
            active_transfer_streams: HashMap::new(),
            completed_transfer_streams: HashMap::new(),
            trust_session: None,
            hardware_inbox: std::collections::VecDeque::new(),
            synergy_incoming: HashMap::new(),
            synergy_events: std::collections::VecDeque::new(),
        };

        let (sent_tx, sent_rx) = std::sync::mpsc::channel();
        let src_clone = src_path.clone();
        let sender = std::thread::spawn(move || {
            crate::native_send::stream_synergy_files_on_channel(
                IpAddr::V4(std::net::Ipv4Addr::LOCALHOST),
                server_port,
                PROBE_CHANNEL_ID,
                transport_key_bytes,
                7788,
                &[src_clone],
                |ev| {
                    let _ = sent_tx.send(ev);
                },
            );
        });

        let started = Instant::now();
        let deadline = started + Duration::from_secs(10);
        let mut trust_state = TrustRuntimeState::new("TESTMAC9".to_owned(), String::new());
        let dummy_remote: SocketAddr = "127.0.0.1:9999".parse().unwrap();
        let mut received_event = None;
        while Instant::now() < deadline {
            let now = crate::link_tick(started);
            let _ = ch
                .poll::<NoopPasteboard>(
                    dummy_remote,
                    IpAddr::V4(std::net::Ipv4Addr::LOCALHOST),
                    "PEER1234",
                    now,
                    &mut trust_state,
                    None,
                    None,
                )
                .unwrap();
            if let Some(ev) = ch.synergy_events.pop_front() {
                received_event = Some(ev);
                // Pump a few extra ticks so the Succeeded ACK reaches the sender.
                for _ in 0..10 {
                    std::thread::sleep(Duration::from_millis(10));
                    let _ = ch.poll::<NoopPasteboard>(
                        dummy_remote,
                        IpAddr::V4(std::net::Ipv4Addr::LOCALHOST),
                        "PEER1234",
                        crate::link_tick(started),
                        &mut trust_state,
                        None,
                        None,
                    );
                }
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }

        sender.join().unwrap();
        let sent_event = sent_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(
            sent_event,
            SynergyEvent::FileSent {
                session_id: 7788,
                filename: "sample_photo.jpg".to_owned(),
                bytes: 150_000,
            }
        );
        match received_event {
            Some(SynergyEvent::FileReceived {
                session_id,
                filename,
                path,
                bytes,
            }) => {
                assert_eq!(session_id, 7788);
                assert_eq!(filename, "sample_photo.jpg");
                assert_eq!(bytes, 150_000);
                assert_eq!(std::fs::read(&path).unwrap(), payload);
            }
            other => panic!("expected FileReceived, got {other:?}"),
        }
        let _ = std::fs::remove_dir_all(&temp_root);
    }

    fn test_file_transfer_channel(
        socket: UdpSocket,
        inbox_dir: PathBuf,
        server: ExpressDataServer,
    ) -> ChannelSocket {
        ChannelSocket {
            socket,
            endpoint: Endpoint::new(),
            transport_key: RecordKey::new(&[0x11; 32]),
            remote: None,
            service_kind: ServiceKind::FileTransfer,
            logical_tx: 0,
            local_seq: 0,
            peer_seq: 0,
            negotiated: true,
            pending_handshake_at: None,
            peer_mtu: usize::try_from(DEFAULT_CHANNEL_MTU).unwrap_or(65_280),
            file_policy: IncomingFilePolicy::AutoAccept,
            pending_file_offer: None,
            inbox_dir,
            reassembler: FragmentReassembler::new(),
            byte_stream: ByteStreamReassembler::new(),
            next_control_serial: 0,
            express_server: Some(server),
            received_files: Vec::new(),
            completed_tasks: 0,
            transfer_manifest: None,
            active_transfer_streams: HashMap::new(),
            completed_transfer_streams: HashMap::new(),
            trust_session: None,
            hardware_inbox: std::collections::VecDeque::new(),
            synergy_incoming: HashMap::new(),
            synergy_events: std::collections::VecDeque::new(),
        }
    }

    #[test]
    fn set_inbox_dir_updates_runtime_path_and_active_file_transfer_channel() {
        let root = std::env::temp_dir().join(format!(
            "mcl-set-inbox-{}-{}",
            std::process::id(),
            crate::now_millis()
        ));
        let (initial, updated) = (root.join("initial"), root.join("updated"));
        std::fs::create_dir_all(&initial).unwrap();
        let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
        let peer_addr = socket.local_addr().unwrap();
        let options = ReceiveOptions {
            template: None,
            identity: DidShort::parse("0F1E2D3C").unwrap(),
            name: "test",
            phone: None,
            port: 0,
            duration: None,
            offer_mode: OfferMode::ReceiveFiles,
            inbox_dir: initial.clone(),
            auto_accept: true,
            clipboard: false,
            external_clipboard: false,
            notification_sync: false,
            discoverable_by_everyone: true,
            identity_bundle: None,
        };
        let key = generate_transfer_key().unwrap();
        let server = ExpressDataServer::start("127.0.0.1:0", &key, initial.clone()).unwrap();
        let ch_sock = UdpSocket::bind("127.0.0.1:0").unwrap();
        ch_sock.set_nonblocking(true).unwrap();
        let mut links = HashMap::from([(
            peer_addr,
            Link {
                endpoint: Endpoint::new(),
                remote: peer_addr,
                peer_did: "BA1BB132".to_owned(),
                peer_account_hash: "0000".to_owned(),
                last_seen: Instant::now(),
                keepalive_enabled: false,
                last_ping: Instant::now(),
                offer: OfferStage::Idle,
                outbound_mesh: None,
                outbound_synergy: None,
                next_local_seq: 1,
                channel_sockets: vec![test_file_transfer_channel(ch_sock, initial.clone(), server)],
                mesh: None,
                mesh_disconnected: false,
            },
        )]);
        let mut active_inbox = initial;
        let mut require_approval = false;
        let mut trust_state = TrustRuntimeState::new("0F1E2D3C".to_owned(), String::new());
        let mut notif_state = NotificationRuntimeState::new(false, root.join("notif.json"));

        process_command::<NoopPasteboard>(
            ServiceCommand::SetInboxDir(updated.clone()),
            &socket,
            0,
            &options,
            &mut active_inbox,
            &mut require_approval,
            &mut links,
            &mut trust_state,
            &mut notif_state,
            None,
            None,
        );

        assert_eq!(active_inbox, updated);
        assert_eq!(links[&peer_addr].channel_sockets[0].inbox_dir, updated);

        process_command::<NoopPasteboard>(
            ServiceCommand::SetTransferApproval {
                require_approval: true,
            },
            &socket,
            0,
            &options,
            &mut active_inbox,
            &mut require_approval,
            &mut links,
            &mut trust_state,
            &mut notif_state,
            None,
            None,
        );
        assert!(require_approval);
        let ch = &links[&peer_addr].channel_sockets[0];
        assert_eq!(ch.file_policy, IncomingFilePolicy::RequireApproval);
        ch.express_server
            .as_ref()
            .unwrap()
            .start_receive(9, "after-switch.bin")
            .unwrap();
        assert_eq!(std::fs::read_dir(&updated).unwrap().count(), 1);
        drop(links);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn emit_diagnostic_forwards_message_to_event_callback() {
        let seen = std::cell::RefCell::new(Vec::new());
        let cb = |ev: crate::NativeEvent| seen.borrow_mut().push(ev);
        emit_diagnostic(Some(&cb), "clipboard read busy".to_owned());
        let events = seen.into_inner();
        assert_eq!(events.len(), 1);
        assert!(matches!(
            &events[0],
            crate::NativeEvent::DiagnosticLog { message } if message == "clipboard read busy"
        ));
    }

    #[test]
    fn same_account_only_rejects_unsolicited_stranger_hello() {
        let server_sock = UdpSocket::bind("127.0.0.1:0").unwrap();
        server_sock
            .set_read_timeout(Some(Duration::from_millis(20)))
            .unwrap();
        let server_addr = server_sock.local_addr().unwrap();

        let client_sock = UdpSocket::bind("127.0.0.1:0").unwrap();
        let mut client_ep = Endpoint::new();
        let hello = HelloRole::Initiator.build(
            DidShort::parse("12345678").unwrap(),
            "Stranger Phone",
            "BEEF",
        );
        for d in client_ep.send_datagrams(&hello.to_bytes(), 1).unwrap() {
            client_sock.send_to(&d, server_addr).unwrap();
        }

        let options = ReceiveOptions {
            template: None,
            identity: DidShort::parse("0F1E2D3C").unwrap(),
            name: "Private Mac",
            phone: None,
            port: 0,
            duration: Some(Duration::from_millis(120)),
            offer_mode: OfferMode::ReceiveFiles,
            inbox_dir: std::env::temp_dir(),
            auto_accept: true,
            clipboard: false,
            external_clipboard: false,
            notification_sync: false,
            discoverable_by_everyone: false,
            identity_bundle: None,
        };
        let stop = std::sync::atomic::AtomicBool::new(false);
        let summary = run_udp_loop_with_clipboard_and_events::<NoopPasteboard>(
            &server_sock,
            None,
            &options,
            None,
            &stop,
            None,
            None,
        )
        .unwrap();
        assert_eq!(summary.greeted, 0);
    }

    #[test]
    fn bind_receiver_udp_socket_falls_back_when_port_is_in_use() {
        let occupied = UdpSocket::bind(("0.0.0.0", 0)).unwrap();
        let occupied_port = occupied.local_addr().unwrap().port();
        let (fallback, note) = bind_receiver_udp_socket(occupied_port).unwrap();
        let fallback_port = fallback.local_addr().unwrap().port();
        assert_ne!(fallback_port, 0);
        if fallback_port != occupied_port {
            let note = note.expect("expected fallback diagnostic message");
            assert!(note.contains(&occupied_port.to_string()));
            assert!(note.contains(&fallback_port.to_string()));
        }
    }

    #[test]
    fn completed_file_channel_error_is_suppressed_after_transfer() {
        let inbox = std::env::temp_dir().join(format!("mcl-channel-err-{}", std::process::id()));
        std::fs::create_dir_all(&inbox).unwrap();
        let key = generate_transfer_key().unwrap();
        let server = ExpressDataServer::start("127.0.0.1:0", &key, inbox.clone()).unwrap();
        let mut channel = test_file_transfer_channel(
            UdpSocket::bind("127.0.0.1:0").unwrap(),
            inbox.clone(),
            server,
        );
        // No transfer started or completed yet -> genuine channel failure.
        assert!(should_report_file_channel_error(&channel));

        // Transfer completed and no active stream or pending offer -> benign close.
        channel.completed_transfer_streams.insert(1, Some(0));
        assert!(!should_report_file_channel_error(&channel));

        // Active stream still running -> must report failure.
        channel.active_transfer_streams.insert(2, Some(1));
        assert!(should_report_file_channel_error(&channel));
        channel.active_transfer_streams.clear();

        // Pending file offer awaiting approval -> must report failure.
        channel.pending_file_offer = Some(PendingFileOffer {
            offer_id: 1,
            peer: "127.0.0.1:12345".parse().unwrap(),
            request: FileSendRequest::default(),
        });
        assert!(should_report_file_channel_error(&channel));
        let _ = std::fs::remove_dir_all(&inbox);
    }

    #[test]
    fn duplicate_recent_hello_emits_peer_connected_once() {
        let server_sock = UdpSocket::bind("127.0.0.1:0").unwrap();
        server_sock
            .set_read_timeout(Some(Duration::from_millis(20)))
            .unwrap();
        let server_addr = server_sock.local_addr().unwrap();

        let client_sock = UdpSocket::bind("127.0.0.1:0").unwrap();
        let hello = HelloRole::Initiator.build(
            DidShort::parse("12345678").unwrap(),
            "Repeat Phone",
            "0000",
        );
        // Each phone retry starts a fresh KCP Endpoint (sn = 0), which hits `incoming_hello`.
        for _ in 0..2 {
            let mut client_ep = Endpoint::new();
            for d in client_ep.send_datagrams(&hello.to_bytes(), 1).unwrap() {
                client_sock.send_to(&d, server_addr).unwrap();
            }
        }

        let events = std::cell::RefCell::new(Vec::new());
        let on_event = |ev: crate::NativeEvent| events.borrow_mut().push(ev);
        let options = ReceiveOptions {
            template: None,
            identity: DidShort::parse("0F1E2D3C").unwrap(),
            name: "Dedup PC",
            phone: None,
            port: 0,
            duration: Some(Duration::from_millis(120)),
            offer_mode: OfferMode::ReceiveFiles,
            inbox_dir: std::env::temp_dir(),
            auto_accept: true,
            clipboard: false,
            external_clipboard: false,
            notification_sync: false,
            discoverable_by_everyone: true,
            identity_bundle: None,
        };
        let stop = std::sync::atomic::AtomicBool::new(false);
        let summary = run_udp_loop_with_clipboard_and_events::<NoopPasteboard>(
            &server_sock,
            None,
            &options,
            None,
            &stop,
            None,
            Some(&on_event),
        )
        .unwrap();
        assert_eq!(summary.greeted, 2);
        let peer_connected = events
            .borrow()
            .iter()
            .filter(|ev| matches!(ev, crate::NativeEvent::PeerConnected { .. }))
            .count();
        assert_eq!(peer_connected, 1);
    }

    #[test]
    fn compute_next_wake_deadline_blocks_indefinitely_when_idle() {
        assert_eq!(
            compute_next_wake_deadline(false, None, None, None, None, None),
            None
        );
        assert_eq!(
            compute_next_wake_deadline(
                false,
                None,
                Some(Duration::from_secs(60)),
                None,
                None,
                Some(Duration::from_secs(10)),
            ),
            Some(Duration::from_secs(10))
        );
        assert_eq!(
            compute_next_wake_deadline(
                true,
                Some(Duration::from_secs(5)),
                Some(Duration::from_secs(60)),
                Some(Duration::from_millis(500)),
                Some(Duration::from_millis(300)),
                Some(Duration::from_secs(10)),
            ),
            Some(POLL_INTERVAL)
        );
    }

    #[test]
    fn cross_subnet_warning_flags_usb_tethering_mismatch_only() {
        let ifaces = [(
            Ipv4Addr::new(10, 150, 233, 235),
            Ipv4Addr::new(255, 255, 255, 0),
        )];
        let warn = cross_subnet_warning(IpAddr::V4(Ipv4Addr::new(192, 168, 0, 106)), &ifaces)
            .expect("expected cross-subnet warning");
        assert!(warn.contains("192.168.0.106"));
        assert!(warn.contains("10.150.233.235"));
        assert!(warn.contains("同一 Wi-Fi"));

        assert!(
            cross_subnet_warning(IpAddr::V4(Ipv4Addr::new(10, 150, 233, 252)), &ifaces).is_none()
        );
        assert!(cross_subnet_warning(IpAddr::V4(Ipv4Addr::LOCALHOST), &ifaces).is_none());
    }
