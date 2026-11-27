//! Native-share discovery and the phone-initiated physical link.

use std::io::{self, ErrorKind};
use std::net::{IpAddr, SocketAddr, UdpSocket};
use std::path::Path;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use mc_discovery::responder::Responder;
use mc_identity::logical_crypto::RecordKey;
use mc_proto::announce::{self, Announcement, FileAuthRequest};
use mc_proto::channel::{self, PortRequest};
use mc_proto::did::DidShort;
use mc_proto::discovery::ComputerAdvert;
use mc_proto::express::{AppId, FILE_TRANSFER_SERVICE, ServiceName};
use mc_proto::hello::{DeviceInfo, Hello};
use mc_proto::kcp::Segment;
use mc_proto::logical::{self, ConnectionRequest};
use mc_proto::pb::Field;
use mc_transport::endpoint::{Endpoint, Message, keepalive_request_counter};
use mc_transport::link::{Envelope, KIND_ENCRYPTED};
use ring::rand::{SecureRandom as _, SystemRandom};

const POLL_INTERVAL: Duration = Duration::from_millis(20);
const IDLE_TIMEOUT: Duration = Duration::from_secs(30);

/// How far to advance the phone-initiated exchange.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum OfferMode {
    Observe,
    ExchangeKeys,
    ConfirmLink,
}

/// Binds the listener before advertising its assigned port.
pub fn run(
    template: Option<&Path>,
    identity: DidShort,
    name: &str,
    phone: Option<IpAddr>,
    port: u16,
    duration: Duration,
    offer_mode: OfferMode,
) -> Result<(), Box<dyn std::error::Error>> {
    let socket = UdpSocket::bind(("0.0.0.0", port))?;
    socket.set_read_timeout(Some(POLL_INTERVAL))?;
    let port = socket.local_addr()?.port();
    let record = if let Some(template) = template {
        super::computer_txt(template, identity, name, Some(port))?
    } else {
        let advert = ComputerAdvert::without_account(identity, name, port);
        super::computer_record(&advert, identity, name)
    };
    let mut responder = Responder::with_timeout(identity, record, POLL_INTERVAL)?;
    let stop = super::hyperconnect::install_signal_flag().map_err(io::Error::other)?;
    responder.announce()?;
    let peer = phone.map_or_else(|| "a phone greeting".to_owned(), |phone| phone.to_string());
    println!("Advertising {name:?} ({identity}); listening on UDP {port} for {peer}");

    let started = Instant::now();
    let mut link = None;
    let mut greeted = 0_u32;
    let mut control = 0_u32;
    let mut buffer = [0; 4096];
    while started.elapsed() < duration && !stop.load(Ordering::Relaxed) {
        responder.announce_if_due()?;
        responder.poll()?;
        if let Some(session) = &mut link {
            let session: &mut Link = session;
            if session.last_seen.elapsed() >= IDLE_TIMEOUT
                || session.flush(&socket, started).is_err()
            {
                link = None;
            } else {
                session.poll_channel_socket();
            }
        }
        let (length, from) = match socket.recv_from(&mut buffer) {
            Ok(packet) => packet,
            Err(error) if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                continue;
            }
            Err(error) => return Err(error.into()),
        };
        if phone.is_some_and(|phone| from.ip() != phone)
            || link
                .as_ref()
                .is_some_and(|session| from.ip() != session.remote.ip())
        {
            continue;
        }
        let datagram = &buffer[..length];
        let now = super::link_tick(started);

        if let Some(session) = link.as_mut().filter(|session| session.remote == from) {
            let messages = match session.endpoint.receive(datagram, now) {
                Ok(messages) => messages,
                Err(error) => {
                    eprintln!("<- ignored an invalid transport packet from {from}: {error}");
                    continue;
                }
            };
            for message in messages {
                control += u32::from(session.handle_message(&socket, now, &message, offer_mode)?);
            }
            session.last_seen = Instant::now();
            session.flush(&socket, started)?;
        } else if let Some((mut endpoint, hello)) = incoming_hello(datagram, now) {
            greeted += 1;
            println!(
                "<- phone initiated hello from {from} (id {})",
                hello.device.device_id
            );
            let response = response_hello(identity, name);
            send(
                &socket,
                from,
                endpoint.send_datagrams(&response.to_bytes(), now)?,
            )?;
            link = Some(Link {
                endpoint,
                remote: from,
                last_seen: Instant::now(),
                offer: OfferStage::Idle,
                channel_socket: None,
            });
        }
    }
    responder.withdraw()?;
    println!("{greeted} phone-initiated link(s), {control} kind-17 control message(s)");
    Ok(())
}

struct Link {
    endpoint: Endpoint,
    remote: SocketAddr,
    last_seen: Instant,
    offer: OfferStage,
    channel_socket: Option<UdpSocket>,
}

enum OfferStage {
    Idle,
    WaitingStatus(u64),
    WaitingKey(u64),
    Protected {
        transaction: u64,
        key: Box<RecordKey>,
        response_sent: bool,
        port_request: Option<PortRequest>,
    },
}

impl Link {
    fn handle_message(
        &mut self,
        socket: &UdpSocket,
        now: u32,
        message: &Message,
        offer_mode: OfferMode,
    ) -> Result<bool, Box<dyn std::error::Error>> {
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
            if let Ok(frame) = Announcement::parse(&message.bytes) {
                if let Some(body) = &frame.protected_body {
                    println!("<- kind 17 protected body, {} bytes", body.len());
                } else {
                    println!(
                        "<- kind 17 category={} services={:?}",
                        frame.category,
                        frame.names()
                    );
                }
                if offer_mode != OfferMode::Observe {
                    self.advance_offer(socket, now, &frame, offer_mode)?;
                }
            } else {
                println!("<- kind 17 control, {} bytes", message.bytes.len());
            }
            return Ok(true);
        } else if message.kind == Some(KIND_ENCRYPTED) {
            println!(
                "<- kind 41 encrypted control, {} bytes",
                message.bytes.len()
            );
        } else {
            println!(
                "<- link message kind={:?}, {} bytes",
                message.kind,
                message.bytes.len()
            );
        }
        Ok(false)
    }

    fn advance_offer(
        &mut self,
        socket: &UdpSocket,
        now: u32,
        frame: &Announcement,
        mode: OfferMode,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let transaction = frame.sent_at;
        let (next, label, reply) = match (&mut self.offer, frame.file_auth_request) {
            (OfferStage::Idle, _) if is_file_offer(frame) => (
                OfferStage::WaitingStatus(transaction),
                "offer acknowledgement",
                announce::build_offer_ack(transaction),
            ),
            (OfferStage::WaitingStatus(expected), Some(FileAuthRequest::Status))
                if *expected == transaction && frame.category == 6 =>
            {
                (
                    OfferStage::WaitingKey(transaction),
                    "signed-out status",
                    announce::build_file_signed_out_response(transaction),
                )
            }
            (OfferStage::WaitingKey(expected), Some(FileAuthRequest::Key(peer)))
                if *expected == transaction && frame.category == 6 =>
            {
                let (response, key) = match RecordKey::respond(&peer) {
                    Ok(response) => response,
                    Err(error) => {
                        eprintln!("<- ignored file key exchange: {error}");
                        return Ok(());
                    }
                };
                (
                    OfferStage::Protected {
                        transaction,
                        key: Box::new(key),
                        response_sent: false,
                        port_request: None,
                    },
                    "fresh public key",
                    announce::build_file_key_response(
                        &response.random,
                        &response.point,
                        transaction,
                    ),
                )
            }
            (
                OfferStage::Protected {
                    transaction: expected,
                    key,
                    response_sent,
                    port_request,
                },
                _,
            ) if *expected == transaction => {
                let Some(body) = frame.protected_body.as_deref() else {
                    return Ok(());
                };
                match inspect_protected(key, body, *response_sent) {
                    ProtectedFrame::Request(request) if mode == OfferMode::ConfirmLink => {
                        *port_request = inspect_port_request(&request.private_data);
                        let response = key.seal(&logical::connection_response(0, &[]))?;
                        let reply = announce::wrap_protected(transaction, &response);
                        send(
                            socket,
                            self.remote,
                            self.endpoint.send_datagrams(&reply, now)?,
                        )?;
                        *response_sent = true;
                        println!(
                            "-> protected logical connection response ({} bytes)",
                            reply.len()
                        );
                    }
                    ProtectedFrame::Accepted if let Some(request) = port_request.take() => {
                        let (channel_socket, reply) = open_channel_socket(key, &request)?;
                        send(
                            socket,
                            self.remote,
                            self.endpoint.send_datagrams(&reply, now)?,
                        )?;
                        println!(
                            "-> protected channel response, listening on UDP {}",
                            channel_socket.local_addr()?.port()
                        );
                        self.channel_socket = Some(channel_socket);
                    }
                    _ => {}
                }
                return Ok(());
            }
            _ => return Ok(()),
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

    fn poll_channel_socket(&mut self) {
        let Some(socket) = &self.channel_socket else {
            return;
        };
        let mut buffer = [0; 4096];
        match socket.recv_from(&mut buffer) {
            Ok((len, peer)) if peer.ip() == self.remote.ip() => {
                println!("<- phone sent {len} bytes on the negotiated UDP port");
                if let Ok((segment, _)) = Segment::parse(&buffer[..len]) {
                    println!("<- channel transport command {:?}", segment.command);
                }
                self.channel_socket = None;
            }
            Ok(_) => {}
            Err(error) if error.kind() == ErrorKind::WouldBlock => {}
            Err(error) => {
                eprintln!("<- channel socket: {error}");
                self.channel_socket = None;
            }
        }
    }
}

enum ProtectedFrame {
    Request(ConnectionRequest),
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
    if ServiceName::parse(&request.service).is_some_and(|name| is_file_service(&name)) {
        ProtectedFrame::Request(request)
    } else {
        ProtectedFrame::Ignore
    }
}

fn open_channel_socket(
    key: &RecordKey,
    request: &PortRequest,
) -> Result<(UdpSocket, Vec<u8>), Box<dyn std::error::Error>> {
    let socket = UdpSocket::bind(("0.0.0.0", 0))?;
    socket.set_nonblocking(true)?;
    let mut random = [0; 32];
    SystemRandom::new()
        .fill(&mut random)
        .map_err(|_| io::Error::other("could not generate the channel random value"))?;
    let plaintext = channel::port_response(
        request.peer_channel,
        1,
        socket.local_addr()?.port(),
        &random,
    );
    let mut body = vec![1, 1];
    body.extend_from_slice(&key.seal(&plaintext)?);
    let packet = Envelope::new(KIND_ENCRYPTED, body).to_vec();
    Ok((socket, packet))
}

fn send(socket: &UdpSocket, to: SocketAddr, datagrams: Vec<Vec<u8>>) -> io::Result<()> {
    for datagram in datagrams {
        socket.send_to(&datagram, to)?;
    }
    Ok(())
}

fn is_file_offer(frame: &Announcement) -> bool {
    frame.category == 5
        && frame.services.iter().any(|service| {
            service
                .service_name()
                .is_some_and(|name| is_file_service(&name))
        })
}

fn is_file_service(name: &ServiceName) -> bool {
    name.app() == AppId::HyperConnect && name.service() == FILE_TRANSFER_SERVICE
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

fn response_hello(identity: DidShort, name: &str) -> Hello {
    let now = super::now_millis();
    Hello {
        message_id: now & u64::from(u32::MAX),
        role: 2,
        body_field: 4,
        sent_at_ms: now,
        device: DeviceInfo {
            device_id: identity.to_text(),
            marker: 1,
            account_hash: "0000".to_owned(),
            device_type: u64::from(mc_proto::discovery::TYPE_COMPUTER),
            name: name.to_owned(),
            app_version: super::VERSION.to_owned(),
            extras: vec![
                (9, Field::Varint(262_274)),
                (10, Field::Bytes(vec![0x0d, 0x01, 0x10, 0x00, 0x00])),
                (12, Field::Bytes(vec![0x08, 0x01])),
                (13, Field::Varint(256)),
            ],
            ..DeviceInfo::default()
        },
        advert: Vec::new(),
        extras: vec![
            (3, Field::Varint(256)),
            (6, Field::Bytes(vec![0x08, 0x80, 0x02, 0x2a, 0x00])),
            (6, Field::Bytes(vec![0x08, 0x80, 0x40, 0x2a, 0x00])),
            (7, Field::Bytes(Vec::new())),
        ],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let answer = response_hello(identity, "Test Mac");
        let answer = phone
            .receive(&mac.send(&answer.to_bytes(), 20).unwrap(), 25)
            .unwrap();
        let answer = Hello::parse(&answer[0].bytes).unwrap();
        assert_eq!((answer.role, answer.body_field), (2, 4));
        assert_eq!(answer.device.device_id, identity.to_text());
        assert_eq!(answer.device.account_hash, "0000");
        assert_eq!(phone.session().in_flight(), 0);
    }
}
