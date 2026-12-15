//! The cloud device-messaging channel lyra keeps open.
//!
//! lyra's account layer does not poll for the device list; it holds a TLS
//! connection to Xiaomi's messaging relay and receives pushes on it:
//!
//! ```text
//! TLS  ->  app.chat.xiaomi.net:5170
//! send ->  packet(header: CRequest { cmd: "CBIND", ... }, payload: CBindPayload { ... })
//! recv <-  packet(header: CResponse { cmd: "CBIND", ... }, payload: CBindResponse { result: true })
//! recv <-  packet(header: CResponse { cmd: "SECMSG", ... }, payload: opaque text)
//! ```
//!
//! A packet is `magic, version, type, header_len, payload_len, header, payload,
//! adler32` with every integer big-endian and the checksum covering everything
//! before it.

pub mod client;

use mc_proto::checksum::adler32;
use mc_proto::pb::{self, Encoder};

/// Packet magic, `49918`.
pub const MAGIC: u16 = 49_918;

/// Packet format version.
pub const FORMAT_VERSION: u16 = 6;

/// Packet type every message uses.
pub const PACKET_TYPE: u16 = 2;

/// Largest packet this implementation will accept.
pub const MAX_PACKET: usize = 16 * 1024 * 1024;

/// Fixed part of a packet: magic through to the payload length.
const PREFIX_LEN: usize = 12;

/// Checksum width.
const TRAILER_LEN: usize = 4;

/// Host the relay lives on.
pub const HOST: &str = "app.chat.xiaomi.net";

/// Relay port.
pub const PORT: u16 = 5170;

/// Channel id bound on the messaging relay.
pub const CHANNEL_ID: u64 = 2;

/// Client protocol version sent in the bind payload.
pub const CLIENT_VERSION: u64 = 106;

/// SDK version sent in the bind payload.
pub const SDK_VERSION: u64 = 33;

/// Service domain the relay routes on.
pub const DOMAIN: &str = "xiaomi.com";

/// Authentication method name.
pub const METHOD: &str = "XIAOMI-PASS";

/// Heartbeat interval in milliseconds.
pub const PING_INTERVAL_MS: u64 = 180_000;

/// Device model and OS strings to report in [`BindPayload`] on this platform.
///
/// macOS keeps the historical `mcl` probe model so existing CLI bind behaviour is
/// unchanged; Windows reports a plain PC model and `Windows` so the relay and
/// the account's device list never label a Windows host as a Mac. Linux keeps
/// the historical probe model with its own OS name.
#[must_use]
pub const fn bind_identity() -> (&'static str, &'static str) {
    if cfg!(windows) {
        (
            mc_proto::platform::model_name(),
            mc_proto::platform::os_name(),
        )
    } else {
        ("mcl", mc_proto::platform::os_name())
    }
}

/// Commands carried in `CRequest::cmd` and `CResponse::cmd`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    /// Bind this connection to the relay as a device.
    CBind,
    /// The relay pushed a message.
    SecMsg,
    /// The relay ended the session.
    Kick,
    /// Heartbeat.
    Ping,
    /// A command this build does not classify.
    Other(String),
}

impl Command {
    /// Classifies a command string from the wire.
    #[must_use]
    pub fn from_wire(value: &str) -> Self {
        match value {
            "CBIND" => Self::CBind,
            "SECMSG" => Self::SecMsg,
            "KICK" => Self::Kick,
            "PING" => Self::Ping,
            other => Self::Other(other.to_owned()),
        }
    }

    /// The command string.
    #[must_use]
    pub fn as_wire(&self) -> &str {
        match self {
            Self::CBind => "CBIND",
            Self::SecMsg => "SECMSG",
            Self::Kick => "KICK",
            Self::Ping => "PING",
            Self::Other(other) => other,
        }
    }
}

/// Something that went wrong with a channel packet.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum FrameError {
    /// The buffer is shorter than the fixed prefix.
    #[error("packet is {0} bytes, shorter than the {PREFIX_LEN}-byte prefix")]
    TooShort(usize),
    /// The magic number did not match.
    #[error("bad magic {0:#06x}")]
    BadMagic(u16),
    /// The packet claimed to be larger than [`MAX_PACKET`].
    #[error("packet claims {0} bytes, over the limit")]
    TooLarge(usize),
    /// The buffer holds a partial packet; more bytes are needed.
    #[error("incomplete packet: need {0} bytes")]
    Incomplete(usize),
    /// The trailing checksum did not match the body.
    #[error("checksum mismatch: computed {computed:#010x}, packet said {claimed:#010x}")]
    Checksum {
        /// Checksum over the body.
        computed: u32,
        /// Checksum carried in the packet.
        claimed: u32,
    },
}

/// One framed packet: a header and a payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Packet {
    /// The encoded header message.
    pub header: Vec<u8>,
    /// The encoded payload message.
    pub payload: Vec<u8>,
}

impl Packet {
    /// Builds a packet from already-encoded messages.
    #[must_use]
    pub fn new(header: Vec<u8>, payload: Vec<u8>) -> Self {
        Self { header, payload }
    }

    /// Serialises the packet with its prefix and trailing checksum.
    #[must_use]
    pub fn to_vec(&self) -> Vec<u8> {
        let total = PREFIX_LEN + self.header.len() + self.payload.len() + TRAILER_LEN;
        let mut out = Vec::with_capacity(total);
        out.extend_from_slice(&MAGIC.to_be_bytes());
        out.extend_from_slice(&FORMAT_VERSION.to_be_bytes());
        out.extend_from_slice(&PACKET_TYPE.to_be_bytes());
        // Header and payload lengths are limited by the packet size cap.
        out.extend_from_slice(
            &u16::try_from(self.header.len())
                .unwrap_or(u16::MAX)
                .to_be_bytes(),
        );
        out.extend_from_slice(
            &u32::try_from(self.payload.len())
                .unwrap_or(u32::MAX)
                .to_be_bytes(),
        );
        out.extend_from_slice(&self.header);
        out.extend_from_slice(&self.payload);
        let checksum = adler32(&out);
        out.extend_from_slice(&checksum.to_be_bytes());
        out
    }

    /// Reads one packet from the front of `input`.
    ///
    /// Returns the packet and how many bytes it consumed, or
    /// [`FrameError::Incomplete`] when more data is needed.
    pub fn parse(input: &[u8]) -> Result<(Self, usize), FrameError> {
        if input.len() < PREFIX_LEN {
            return Err(FrameError::TooShort(input.len()));
        }
        let magic = u16::from_be_bytes([input[0], input[1]]);
        if magic != MAGIC {
            return Err(FrameError::BadMagic(magic));
        }
        let header_len = usize::from(u16::from_be_bytes([input[6], input[7]]));
        let payload_len = u32::from_be_bytes([input[8], input[9], input[10], input[11]]) as usize;
        let total = PREFIX_LEN
            .checked_add(header_len)
            .and_then(|value| value.checked_add(payload_len))
            .and_then(|value| value.checked_add(TRAILER_LEN))
            .ok_or(FrameError::TooLarge(usize::MAX))?;
        if total > MAX_PACKET {
            return Err(FrameError::TooLarge(total));
        }
        if input.len() < total {
            return Err(FrameError::Incomplete(total));
        }
        let body_end = total - TRAILER_LEN;
        let claimed = u32::from_be_bytes([
            input[body_end],
            input[body_end + 1],
            input[body_end + 2],
            input[body_end + 3],
        ]);
        let computed = adler32(&input[..body_end]);
        if computed != claimed {
            return Err(FrameError::Checksum { computed, claimed });
        }
        let header_start = PREFIX_LEN;
        let header_end = header_start + header_len;
        let payload_end = header_end + payload_len;
        Ok((
            Self {
                header: input[header_start..header_end].to_vec(),
                payload: input[header_end..payload_end].to_vec(),
            },
            total,
        ))
    }
}

/// The header of a request this client sends.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Request {
    /// Channel id.
    pub channel_id: Option<u64>,
    /// Account user id.
    pub uuid: Option<u64>,
    /// Service domain.
    pub server: Option<String>,
    /// Resource string identifying this client instance.
    pub resource: Option<String>,
    /// Command name.
    pub command: Option<String>,
    /// Message id.
    pub id: Option<String>,
    /// Direction flag.
    pub direction: Option<u64>,
    /// Cipher flag.
    pub cipher: Option<u64>,
}

impl Request {
    /// Encodes the header.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut encoder = Encoder::new();
        if let Some(value) = self.channel_id {
            encoder.varint(1, value);
        }
        if let Some(value) = self.uuid {
            encoder.varint(2, value);
        }
        encoder
            .opt_text(3, self.server.as_deref())
            .opt_text(4, self.resource.as_deref())
            .opt_text(5, self.command.as_deref())
            .opt_text(7, self.id.as_deref());
        if let Some(value) = self.direction {
            encoder.varint(8, value);
        }
        if let Some(value) = self.cipher {
            encoder.varint(9, value);
        }
        encoder.into_vec()
    }
}

/// The header of a response the relay sends.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Response {
    /// Channel id.
    pub channel_id: Option<u64>,
    /// Account user id.
    pub uuid: Option<u64>,
    /// Service domain.
    pub server: Option<String>,
    /// Resource string.
    pub resource: Option<String>,
    /// Command name.
    pub command: Option<String>,
    /// Message id.
    pub id: Option<String>,
    /// Direction flag.
    pub direction: Option<u64>,
    /// Cipher flag.
    pub cipher: Option<u64>,
    /// Error code, when the relay rejected the request.
    pub error_code: Option<u64>,
    /// Error text, when the relay rejected the request.
    pub error_text: Option<String>,
}

impl Response {
    /// Decodes a response header.
    pub fn decode(bytes: &[u8]) -> Result<Self, pb::PbError> {
        let fields = pb::decode(bytes)?;
        Ok(Self {
            channel_id: pb::varint(&fields, 1),
            uuid: pb::varint(&fields, 2),
            server: pb::text(&fields, 3),
            resource: pb::text(&fields, 4),
            command: pb::text(&fields, 5),
            id: pb::text(&fields, 7),
            direction: pb::varint(&fields, 8),
            cipher: pb::varint(&fields, 9),
            error_code: pb::varint(&fields, 10),
            error_text: pb::text(&fields, 11),
        })
    }

    /// The command this response carries.
    #[must_use]
    pub fn command(&self) -> Option<Command> {
        self.command.as_deref().map(Command::from_wire)
    }
}

/// The payload that binds this connection to the relay.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BindPayload {
    /// Client protocol version.
    pub version: u64,
    /// Device model.
    pub model: String,
    /// Operating system name.
    pub os: String,
    /// Device unique id.
    pub udid: String,
    /// SDK version.
    pub sdk: u64,
    /// Connection point.
    pub connection_point: Option<String>,
    /// Service domain.
    pub host: String,
    /// Locale.
    pub locale: String,
    /// Android version, when the client reports one.
    pub android_version: Option<u64>,
    /// Service token obtained from the account layer.
    pub token: String,
    /// Whether the relay should evict other sessions for this device.
    pub kick: String,
    /// Authentication method.
    pub method: String,
    /// Extra client attributes.
    pub client_attributes: Option<String>,
    /// Extra cloud attributes.
    pub cloud_attributes: Option<String>,
    /// Signature over the token.
    pub signature: String,
}

impl BindPayload {
    /// Encodes the bind payload.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut encoder = Encoder::new();
        encoder
            .varint(1, self.version)
            .text(2, &self.model)
            .text(3, &self.os)
            .text(4, &self.udid)
            .varint(5, self.sdk)
            .opt_text(6, self.connection_point.as_deref())
            .text(7, &self.host)
            .text(8, &self.locale);
        if let Some(value) = self.android_version {
            encoder.varint(10, value);
        }
        encoder
            .text(11, &self.token)
            .text(12, &self.kick)
            .text(13, &self.method)
            .opt_text(14, self.client_attributes.as_deref())
            .opt_text(15, self.cloud_attributes.as_deref())
            .text(16, &self.signature);
        encoder.into_vec()
    }
}

/// The reply to a bind request.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BindResponse {
    /// Opaque challenge the relay returned.
    pub challenge: Option<String>,
    /// Service domain.
    pub host: Option<String>,
    /// Whether the bind succeeded.
    pub result: Option<bool>,
    /// Error class.
    pub error_type: Option<String>,
    /// Error reason.
    pub error_reason: Option<String>,
    /// Error description.
    pub error_description: Option<String>,
}

impl BindResponse {
    /// Decodes the bind reply.
    pub fn decode(bytes: &[u8]) -> Result<Self, pb::PbError> {
        let fields = pb::decode(bytes)?;
        Ok(Self {
            challenge: pb::text(&fields, 1),
            host: pb::text(&fields, 2),
            result: pb::boolean(&fields, 4),
            error_type: pb::text(&fields, 5),
            error_reason: pb::text(&fields, 6),
            error_description: pb::text(&fields, 7),
        })
    }

    /// Whether this reply means the session is established.
    #[must_use]
    pub fn is_accepted(&self) -> bool {
        self.result == Some(true)
    }
}

/// The reason a session was ended.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Kick {
    /// Kick class.
    pub kind: Option<String>,
    /// Machine-readable reason.
    pub reason: Option<String>,
    /// Human-readable description.
    pub description: Option<String>,
}

impl Kick {
    /// Decodes a kick payload.
    pub fn decode(bytes: &[u8]) -> Result<Self, pb::PbError> {
        let fields = pb::decode(bytes)?;
        Ok(Self {
            kind: pb::text(&fields, 1),
            reason: pb::text(&fields, 2),
            description: pb::text(&fields, 3),
        })
    }

    /// Whether the reason means the credentials are no longer usable.
    #[must_use]
    pub fn is_credential_failure(&self) -> bool {
        matches!(
            self.reason.as_deref(),
            Some("token-expired" | "invalid-token")
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packet_round_trips() {
        let packet = Packet::new(vec![0x08, 0x02], b"SECMSG-body".to_vec());
        let bytes = packet.to_vec();
        let (parsed, used) = Packet::parse(&bytes).expect("parse");
        assert_eq!(used, bytes.len());
        assert_eq!(parsed, packet);
    }

    #[test]
    fn packet_prefix_matches_the_vendor_layout() {
        let packet = Packet::new(vec![], vec![]);
        let bytes = packet.to_vec();
        assert_eq!(&bytes[0..2], &MAGIC.to_be_bytes());
        assert_eq!(&bytes[2..4], &FORMAT_VERSION.to_be_bytes());
        assert_eq!(&bytes[4..6], &PACKET_TYPE.to_be_bytes());
        assert_eq!(bytes.len(), PREFIX_LEN + TRAILER_LEN);
        // The trailing checksum is Adler-32 over the body.
        let claimed = u32::from_be_bytes([
            bytes[PREFIX_LEN],
            bytes[PREFIX_LEN + 1],
            bytes[PREFIX_LEN + 2],
            bytes[PREFIX_LEN + 3],
        ]);
        assert_eq!(claimed, adler32(&bytes[..PREFIX_LEN]));
    }

    #[test]
    fn corrupting_a_packet_is_detected() {
        let mut bytes = Packet::new(b"h".to_vec(), b"p".to_vec()).to_vec();
        let last = bytes.len() - 1;
        bytes[last] ^= 0xFF;
        assert!(matches!(
            Packet::parse(&bytes),
            Err(FrameError::Checksum { .. })
        ));
    }

    #[test]
    fn partial_packets_report_how_much_is_missing() {
        let bytes = Packet::new(vec![1, 2], vec![3, 4, 5]).to_vec();
        // A truncated prefix cannot even say how long the packet is.
        assert!(matches!(
            Packet::parse(&bytes[..5]),
            Err(FrameError::TooShort(5))
        ));
        // With the full prefix present the packet length is known.
        match Packet::parse(&bytes[..PREFIX_LEN]) {
            Err(FrameError::Incomplete(needed)) => assert_eq!(needed, bytes.len()),
            other => panic!("expected Incomplete, got {other:?}"),
        }
    }

    #[test]
    fn rejects_a_bad_magic() {
        let mut bytes = Packet::new(vec![], vec![]).to_vec();
        bytes[0] = 0;
        bytes[1] = 0;
        assert!(matches!(
            Packet::parse(&bytes),
            Err(FrameError::BadMagic(0))
        ));
    }

    #[test]
    fn request_header_encodes_the_cbind_fields() {
        let request = Request {
            channel_id: Some(CHANNEL_ID),
            uuid: Some(24_000_000_000),
            server: Some(DOMAIN.to_owned()),
            resource: Some("MiClaw-0F1E2D3C".to_owned()),
            command: Some(Command::CBind.as_wire().to_owned()),
            id: Some("mc_1".to_owned()),
            direction: Some(2),
            cipher: Some(0),
        };
        let fields = pb::decode(&request.encode()).expect("decode");
        assert_eq!(pb::varint(&fields, 1), Some(CHANNEL_ID));
        assert_eq!(pb::varint(&fields, 2), Some(24_000_000_000));
        assert_eq!(pb::text(&fields, 3).as_deref(), Some(DOMAIN));
        assert_eq!(pb::text(&fields, 4).as_deref(), Some("MiClaw-0F1E2D3C"));
        assert_eq!(pb::text(&fields, 5).as_deref(), Some("CBIND"));
        assert_eq!(pb::text(&fields, 7).as_deref(), Some("mc_1"));
        assert_eq!(pb::varint(&fields, 8), Some(2));
        assert_eq!(pb::varint(&fields, 9), Some(0));
    }

    #[test]
    fn bind_payload_uses_the_documented_field_numbers() {
        let (model, os) = bind_identity();
        let payload = BindPayload {
            version: CLIENT_VERSION,
            model: model.to_owned(),
            os: os.to_owned(),
            udid: "0F1E2D3C".to_owned(),
            sdk: SDK_VERSION,
            connection_point: None,
            host: DOMAIN.to_owned(),
            locale: "zh_CN".to_owned(),
            android_version: None,
            token: "tok".to_owned(),
            kick: "0".to_owned(),
            method: METHOD.to_owned(),
            client_attributes: None,
            cloud_attributes: None,
            signature: "sig".to_owned(),
        };
        let fields = pb::decode(&payload.encode()).expect("decode");
        assert_eq!(pb::varint(&fields, 1), Some(CLIENT_VERSION));
        assert_eq!(pb::text(&fields, 2).as_deref(), Some(model));
        assert_eq!(pb::text(&fields, 3).as_deref(), Some(os));
        assert_eq!(pb::text(&fields, 4).as_deref(), Some("0F1E2D3C"));
        assert_eq!(pb::varint(&fields, 5), Some(SDK_VERSION));
        assert_eq!(pb::text(&fields, 7).as_deref(), Some(DOMAIN));
        assert_eq!(pb::text(&fields, 8).as_deref(), Some("zh_CN"));
        assert_eq!(pb::text(&fields, 11).as_deref(), Some("tok"));
        assert_eq!(pb::text(&fields, 12).as_deref(), Some("0"));
        assert_eq!(pb::text(&fields, 13).as_deref(), Some(METHOD));
        assert_eq!(pb::text(&fields, 16).as_deref(), Some("sig"));
        // Optional fields left as None must be absent, not empty.
        assert_eq!(pb::text(&fields, 6), None);
        assert_eq!(pb::varint(&fields, 10), None);
    }

    #[test]
    fn bind_identity_matches_the_build_target() {
        let (model, os) = bind_identity();
        if cfg!(windows) {
            assert_eq!(model, "Windows PC");
            assert_eq!(os, "Windows");
            assert!(!model.contains("MacBook"));
            assert!(!os.contains("macOS"));
        } else if cfg!(target_os = "macos") {
            assert_eq!(model, "mcl");
            assert_eq!(os, "macOS");
        }
    }

    #[test]
    fn decodes_a_successful_bind_reply() {
        let mut encoder = Encoder::new();
        encoder.text(1, "challenge").text(2, DOMAIN).varint(4, 1);
        let reply = BindResponse::decode(encoder.as_slice()).expect("decode");
        assert!(reply.is_accepted());
        assert_eq!(reply.challenge.as_deref(), Some("challenge"));
        assert_eq!(reply.host.as_deref(), Some(DOMAIN));
    }

    #[test]
    fn decodes_a_rejected_bind_reply() {
        let mut encoder = Encoder::new();
        encoder
            .varint(4, 0)
            .text(5, "auth")
            .text(6, "token-expired");
        let reply = BindResponse::decode(encoder.as_slice()).expect("decode");
        assert!(!reply.is_accepted());
        assert_eq!(reply.error_reason.as_deref(), Some("token-expired"));
    }

    #[test]
    fn decodes_a_kick_and_flags_credential_failures() {
        let mut encoder = Encoder::new();
        encoder
            .text(1, "kick")
            .text(2, "token-expired")
            .text(3, "go away");
        let kick = Kick::decode(encoder.as_slice()).expect("decode");
        assert_eq!(kick.kind.as_deref(), Some("kick"));
        assert!(kick.is_credential_failure());

        let mut encoder = Encoder::new();
        encoder.text(2, "another-session");
        assert!(
            !Kick::decode(encoder.as_slice())
                .expect("decode")
                .is_credential_failure()
        );
    }

    #[test]
    fn response_header_decodes_commands() {
        let mut encoder = Encoder::new();
        encoder
            .varint(1, CHANNEL_ID)
            .text(5, "SECMSG")
            .text(7, "42");
        let response = Response::decode(encoder.as_slice()).expect("decode");
        assert_eq!(response.command(), Some(Command::SecMsg));
        assert_eq!(response.id.as_deref(), Some("42"));
    }

    #[test]
    fn commands_round_trip() {
        for command in [
            Command::CBind,
            Command::SecMsg,
            Command::Kick,
            Command::Ping,
            Command::Other("WEIRD".to_owned()),
        ] {
            assert_eq!(Command::from_wire(command.as_wire()), command);
        }
    }
}
