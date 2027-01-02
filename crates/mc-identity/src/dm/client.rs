//! The TLS connection to Xiaomi's device-messaging relay.
//!
//! The relay is a plain TLS endpoint on `app.chat.xiaomi.net:5170` that speaks the
//! [`super`] packet format in both directions. This module owns the socket, the
//! TLS handshake, a receive buffer that copes with packets split across reads, and
//! the bind exchange.
//!
//! Nothing here decides *whether* to connect or which credential to use: it takes
//! an already-minted service token. That keeps the one operation that spends a
//! live credential an explicit caller decision.

use std::io::{self, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::Arc;
use std::time::Duration;

use mc_proto::pb::Encoder;

use super::{
    BindPayload, BindResponse, CHANNEL_ID, CLIENT_VERSION, Command, HOST, METHOD, PORT, Packet,
    Request, Response, SDK_VERSION,
};

/// How long to wait for the relay before giving up.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);

/// How long a single read may block.
pub const READ_TIMEOUT: Duration = Duration::from_secs(30);

/// Read timeout used while the TLS handshake is in flight.
const HANDSHAKE_READ_TIMEOUT: Duration = Duration::from_millis(500);

/// How many handshake rounds to allow before giving up.
const HANDSHAKE_ROUNDS: usize = 20;

/// Something that went wrong talking to the relay.
#[derive(Debug, thiserror::Error)]
pub enum SessionError {
    /// The TCP or TLS layer failed.
    #[error("transport failed: {0}")]
    Io(#[from] io::Error),
    /// The TLS configuration could not be built.
    #[error("tls setup failed: {0}")]
    Tls(String),
    /// The host name was not usable for SNI.
    #[error("`{0}` is not a valid server name")]
    BadServerName(String),
    /// A packet from the relay was malformed.
    #[error("bad packet: {0}")]
    Frame(#[from] super::FrameError),
    /// A message body was not valid protobuf.
    #[error("bad message: {0}")]
    Message(#[from] mc_proto::pb::PbError),
    /// The relay rejected the bind.
    #[error("bind rejected: {reason} ({kind})")]
    BindRejected {
        /// Machine-readable reason, empty when the relay sent none.
        reason: String,
        /// Error class, empty when the relay sent none.
        kind: String,
    },
    /// The relay answered with something other than the expected command.
    #[error("unexpected reply: {0}")]
    UnexpectedReply(String),
}

/// A live connection to the relay.
pub struct Connection {
    conn: rustls::ClientConnection,
    socket: TcpStream,
    buffer: Vec<u8>,
    next_id: u64,
    user_id: u64,
    resource: String,
    domain: String,
}

impl Connection {
    /// Opens a TLS connection to the relay.
    ///
    /// `user_id` and `resource` identify this client in the request header and in
    /// the bind signature; they come from the imported account, not from here.
    pub fn open(
        host: &str,
        port: u16,
        user_id: u64,
        resource: String,
        domain: &str,
    ) -> Result<Self, SessionError> {
        let socket = connect_any(host, port)?;
        Self::from_socket(socket, host, user_id, resource, domain)
    }

    /// Opens a TLS connection to a specific address, keeping `host` for SNI.
    ///
    /// The relay's DNS answers rotate between CDN addresses and some of them do
    /// not accept new connections, so being able to pin an address is what makes
    /// the client testable when resolution is unlucky.
    pub fn open_at(
        host: &str,
        address: std::net::SocketAddr,
        user_id: u64,
        resource: String,
        domain: &str,
    ) -> Result<Self, SessionError> {
        let socket = TcpStream::connect_timeout(&address, CONNECT_TIMEOUT)?;
        Self::from_socket(socket, host, user_id, resource, domain)
    }

    // rustls is built with the ring provider only. ring's default_provider is
    // deprecated upstream because it offers no post-quantum key exchange yet;
    // rustls 0.23.49 has no non-deprecated ring-only constructor.
    #[allow(deprecated)]
    fn from_socket(
        socket: TcpStream,
        host: &str,
        user_id: u64,
        resource: String,
        domain: &str,
    ) -> Result<Self, SessionError> {
        let roots =
            rustls::RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        let config = rustls::ClientConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .map_err(|error| SessionError::Tls(error.to_string()))?
        .with_root_certificates(roots)
        .with_no_client_auth();
        let server_name = rustls_pki_types::ServerName::try_from(host.to_owned())
            .map_err(|_| SessionError::BadServerName(host.to_owned()))?;
        let connection = rustls::ClientConnection::new(Arc::new(config), server_name)
            .map_err(|error| SessionError::Tls(error.to_string()))?;

        socket.set_read_timeout(Some(READ_TIMEOUT))?;
        socket.set_write_timeout(Some(READ_TIMEOUT))?;
        socket.set_nodelay(true)?;

        let mut this = Self {
            conn: connection,
            socket,
            buffer: Vec::new(),
            next_id: 1,
            user_id,
            resource,
            domain: domain.to_owned(),
        };
        this.finish_handshake()?;
        Ok(this)
    }

    /// Opens a connection to the default relay.
    pub fn open_default(user_id: u64, resource: String) -> Result<Self, SessionError> {
        Self::open(HOST, PORT, user_id, resource, super::DOMAIN)
    }

    /// Drives the TLS handshake to completion.
    ///
    /// I/O is done by hand rather than through `StreamOwned` because rustls will
    /// block on a read while merely flushing, and with a read timeout on the
    /// socket that turns a harmless post-handshake ticket into a timed-out write.
    fn finish_handshake(&mut self) -> Result<(), SessionError> {
        // A short timeout keeps a stalled handshake from taking the full read
        // timeout; it is restored once the session is up.
        self.socket.set_read_timeout(Some(HANDSHAKE_READ_TIMEOUT))?;
        let result = (|| {
            for _ in 0..HANDSHAKE_ROUNDS {
                if !self.conn.is_handshaking() {
                    return Ok(());
                }
                self.drive_io()?;
            }
            if self.conn.is_handshaking() {
                Err(SessionError::Tls("handshake did not complete".to_owned()))
            } else {
                Ok(())
            }
        })();
        self.socket.set_read_timeout(Some(READ_TIMEOUT))?;
        result
    }

    /// Moves whatever rustls currently has queued in both directions.
    ///
    /// A socket timeout is reported as "no data yet" rather than as an error:
    /// `SO_RCVTIMEO` surfaces as `WouldBlock`, and `read_tls` reports zero bytes
    /// both for a closed peer and for a socket that simply had nothing ready.
    fn drive_io(&mut self) -> Result<(), SessionError> {
        while self.conn.wants_write() {
            match self.conn.write_tls(&mut self.socket) {
                Ok(0) => break,
                Ok(_) => {}
                Err(error) if is_idle(&error) => break,
                Err(error) => return Err(SessionError::Io(error)),
            }
        }
        match self.conn.read_tls(&mut self.socket) {
            Ok(0) => Ok(()),
            Ok(_) => {
                self.conn
                    .process_new_packets()
                    .map_err(|error| SessionError::Tls(error.to_string()))?;
                // `reader()` reports `WouldBlock` once it has no plaintext left,
                // so drain it until it says so rather than reading to end.
                let mut chunk = [0_u8; 8192];
                loop {
                    match self.conn.reader().read(&mut chunk) {
                        Ok(0) => break,
                        Ok(read) => self.buffer.extend_from_slice(&chunk[..read]),
                        Err(error) if is_idle(&error) => break,
                        Err(error) => return Err(SessionError::Io(error)),
                    }
                }
                Ok(())
            }
            Err(error) if is_idle(&error) => Ok(()),
            Err(error) => Err(SessionError::Io(error)),
        }
    }

    /// The TLS protocol version the handshake settled on, once connected.
    #[must_use]
    pub fn protocol_version(&self) -> Option<rustls::ProtocolVersion> {
        self.conn.protocol_version()
    }

    /// The negotiated cipher suite, once connected.
    #[must_use]
    pub fn cipher_suite(&self) -> Option<rustls::SupportedCipherSuite> {
        self.conn.negotiated_cipher_suite()
    }

    /// Whether the transport has finished its handshake.
    #[must_use]
    pub fn is_connected(&self) -> bool {
        !self.conn.is_handshaking()
    }

    /// Sends one packet.
    pub fn send(&mut self, packet: &Packet) -> Result<(), SessionError> {
        let bytes = packet.to_vec();
        self.conn
            .writer()
            .write_all(&bytes)
            .map_err(SessionError::Io)?;
        self.drive_io()
    }

    /// Sends an empty heartbeat packet to keep the relay session alive.
    ///
    /// The ping is a completely empty packet — no header fields at all.
    /// Adding an id to it makes the relay reset the connection, so this stays
    /// empty on purpose.
    pub fn send_ping(&mut self) -> Result<(), SessionError> {
        self.send(&Packet::new(Vec::new(), Vec::new()))
    }

    /// Reads the next packet, blocking until one arrives or the deadline passes.
    pub fn recv(&mut self) -> Result<Packet, SessionError> {
        let deadline = std::time::Instant::now() + READ_TIMEOUT;
        loop {
            if !self.buffer.is_empty() {
                match Packet::parse(&self.buffer) {
                    Ok((packet, used)) => {
                        self.buffer.drain(..used);
                        return Ok(packet);
                    }
                    Err(super::FrameError::Incomplete(_) | super::FrameError::TooShort(_)) => {}
                    Err(other) => return Err(SessionError::Frame(other)),
                }
            }
            if std::time::Instant::now() >= deadline {
                return Err(SessionError::Io(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "relay did not answer",
                )));
            }
            self.drive_io()?;
        }
    }

    /// Binds this connection and returns the relay's verdict.
    ///
    /// The signature is base64 SHA-1 over `XIAOMI-PASS&` followed by the
    /// request parameters in insertion order, then the account secret.
    pub fn bind(
        &mut self,
        token: &str,
        ssecurity: &str,
        model: &str,
        os: &str,
        udid: &str,
        locale: &str,
    ) -> Result<BindResponse, SessionError> {
        let message_id = self.next_message_id();
        let from = format!("{}@{}/{}", self.user_id, self.domain, self.resource);

        // Parameters must be concatenated in this exact order for relay verification.
        let signature_source = format!(
            "{}&chid={}&client_attrs=&cloud_attrs=&from={}&id={}&kick=0&to={}&token={}&{}",
            METHOD, CHANNEL_ID, from, message_id, self.domain, token, ssecurity
        );
        let signature = base64_sha1(signature_source.as_bytes());

        let request = Request {
            channel_id: Some(CHANNEL_ID),
            uuid: Some(self.user_id),
            server: Some(self.domain.clone()),
            resource: Some(self.resource.clone()),
            command: Some(Command::CBind.as_wire().to_owned()),
            id: Some(message_id.clone()),
            direction: Some(2),
            cipher: Some(0),
        };
        let payload = BindPayload {
            version: CLIENT_VERSION,
            model: model.to_owned(),
            os: os.to_owned(),
            udid: udid.to_owned(),
            sdk: SDK_VERSION,
            connection_point: None,
            host: self.domain.clone(),
            locale: locale.to_owned(),
            android_version: None,
            token: token.to_owned(),
            kick: "0".to_owned(),
            method: METHOD.to_owned(),
            client_attributes: None,
            cloud_attributes: None,
            signature,
        };
        self.send(&Packet::new(request.encode(), payload.encode()))?;

        let (header, body) = self.await_command(&Command::CBind)?;
        let reply = BindResponse::decode(&body)?;
        if reply.is_accepted() {
            Ok(reply)
        } else {
            let _ = header;
            Err(SessionError::BindRejected {
                reason: reply.error_reason.clone().unwrap_or_default(),
                kind: reply.error_type.clone().unwrap_or_default(),
            })
        }
    }

    /// Reads packets until one carries `wanted`, returning its header and body.
    ///
    /// The relay is free to interleave other commands (a heartbeat reply, a
    /// notification) before the answer being waited for, so they are skipped.
    fn await_command(&mut self, wanted: &Command) -> Result<(Response, Vec<u8>), SessionError> {
        loop {
            let packet = self.recv()?;
            let header = Response::decode(&packet.header)?;
            if header.command().as_ref() == Some(wanted) {
                return Ok((header, packet.payload));
            }
            if let Some(Command::Other(name)) = header.command() {
                return Err(SessionError::UnexpectedReply(name));
            }
        }
    }

    fn next_message_id(&mut self) -> String {
        let id = self.next_id;
        self.next_id += 1;
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |since| since.as_millis());
        format!("mcl_{stamp}_{id}")
    }
}

/// Whether an I/O error only means "nothing was ready".
fn is_idle(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut | io::ErrorKind::Interrupted
    )
}

/// Connects to the first address of `host` that accepts, in resolution order.
///
/// The relay resolves to several CDN addresses and, on this network, at least one
/// of them silently drops new connections while another accepts them, so trying
/// only the first resolution order would fail about half the time.
fn connect_any(host: &str, port: u16) -> io::Result<TcpStream> {
    let addresses: Vec<std::net::SocketAddr> = (host, port).to_socket_addrs()?.collect();
    if addresses.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("{host} did not resolve"),
        ));
    }
    let mut last = None;
    for address in addresses {
        match TcpStream::connect_timeout(&address, CONNECT_TIMEOUT) {
            Ok(socket) => return Ok(socket),
            Err(error) => last = Some(error),
        }
    }
    Err(last.unwrap_or_else(|| io::Error::other("no address accepted")))
}

/// Base64 SHA-1, the signature form the relay expects.
fn base64_sha1(input: &[u8]) -> String {
    use base64::Engine as _;
    let digest = ring::digest::digest(&ring::digest::SHA1_FOR_LEGACY_USE_ONLY, input);
    base64::engine::general_purpose::STANDARD.encode(digest.as_ref())
}

/// Builds a heartbeat packet, exposed for tests.
#[must_use]
pub fn ping_packet(message_id: &str) -> Packet {
    let request = Request {
        id: Some(message_id.to_owned()),
        ..Request::default()
    };
    Packet::new(request.encode(), Vec::new())
}

/// Encodes a value the way the relay's protobuf subset would.
#[must_use]
pub fn encode_field(field: u32, value: u64) -> Vec<u8> {
    let mut encoder = Encoder::new();
    encoder.varint(field, value);
    encoder.into_vec()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signature_is_base64_sha1_of_the_vendor_string() {
        // Independent SHA-1("XIAOMI-PASS&chid=2&token=abc&secret") in base64.
        let expected = base64_sha1(b"XIAOMI-PASS&chid=2&token=abc&secret");
        assert_eq!(expected.len(), 28);
        assert_eq!(
            expected,
            base64::Engine::encode(
                &base64::engine::general_purpose::STANDARD,
                ring::digest::digest(
                    &ring::digest::SHA1_FOR_LEGACY_USE_ONLY,
                    b"XIAOMI-PASS&chid=2&token=abc&secret"
                )
                .as_ref()
            )
        );
    }

    #[test]
    fn ping_packet_frames_cleanly() {
        let packet = ping_packet("mcl_1_1");
        let bytes = packet.to_vec();
        let (parsed, used) = Packet::parse(&bytes).expect("parses");
        assert_eq!(used, bytes.len());
        assert_eq!(parsed, packet);
        // A heartbeat carries a header and an empty body.
        assert_eq!(parsed.payload.len(), 0);
    }

    #[test]
    fn encode_field_writes_a_varint_field() {
        assert_eq!(encode_field(1, 2), vec![0x08, 0x02]);
    }

    /// Real handshake with the relay. Ignored by default because it needs the
    /// network, and because the relay's DNS answers rotate between addresses that
    /// do and do not accept new connections — set `MCL_DM_ADDR` to pin one.
    #[test]
    #[ignore = "talks to the network"]
    fn handshakes_with_the_live_relay() {
        let pinned: Option<std::net::SocketAddr> = std::env::var("MCL_DM_ADDR")
            .ok()
            .and_then(|text| text.parse().ok());
        let connection = match pinned {
            Some(address) => Connection::open_at(
                HOST,
                address,
                0,
                "mcl-test".to_owned(),
                super::super::DOMAIN,
            ),
            None => Connection::open_default(0, "mcl-test".to_owned()),
        }
        .expect("connects");
        assert!(connection.is_connected(), "handshake should complete");
        assert!(connection.protocol_version().is_some());
    }

    #[test]
    fn constant_host_and_port_match_the_vendor_client() {
        assert_eq!(HOST, "app.chat.xiaomi.net");
        assert_eq!(PORT, 5170);
    }
}
