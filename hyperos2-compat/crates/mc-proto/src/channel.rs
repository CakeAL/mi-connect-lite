//! The service data carried by Lyra's logical connection during port negotiation,
//! plus the TLV `ChannelFrame` exchanged on the negotiated secondary socket.

use crate::express_frame::{Frame, GroupBuilder};
use crate::pb::{self, Encoder};

/// Default MTU advertised by both peers on a service socket.
pub const DEFAULT_CHANNEL_MTU: u32 = 65_280;

/// Initial service-channel parameters sent by the socket initiator (selector 0).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SocketNegotiation {
    /// Responder channel ID to which the message applies.
    pub target_channel: u32,
    /// Whether synchronous sends are supported.
    pub sync_send: bool,
    /// Maximum payload advertised by the initiator.
    pub mtu: u32,
}

impl SocketNegotiation {
    /// Encodes a plaintext selector-0 negotiation request.
    #[must_use]
    pub fn encode(self) -> Vec<u8> {
        let mut group = GroupBuilder::new();
        group
            .i32(0, i32::try_from(self.target_channel).unwrap_or(i32::MAX))
            .i32(1, i32::from(self.sync_send))
            .i32(2, i32::try_from(self.mtu).unwrap_or(i32::MAX));
        group.finish_one_of(0)
    }

    /// Reads the three parameters in a plaintext channel negotiation.
    #[must_use]
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let frame = Frame::decode(bytes).ok()?;
        if frame.selector != 0 {
            return None;
        }
        let mut values = [None; 3];
        for field in frame.body?.fields() {
            let field = field.ok()?;
            if let Some(value) = values.get_mut(usize::from(field.tag)) {
                if field.kind != 3 || value.is_some() {
                    return None;
                }
                *value = Some(u32::from_be_bytes(field.value.try_into().ok()?));
            }
        }
        let [Some(target_channel), Some(sync @ 0..=1), Some(mtu)] = values else {
            return None;
        };
        (target_channel != 0 && mtu != 0).then_some(Self {
            target_channel,
            sync_send: sync != 0,
            mtu,
        })
    }
}

/// Plaintext negotiation response sent by `ServerChannelListener` (selector 4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SocketNegotiationResponse {
    /// Local channel ID acknowledged by the responder.
    pub channel_id: u32,
    /// Server MTU (observed `65280`).
    pub mtu: u32,
}

impl SocketNegotiationResponse {
    /// Encodes a 42-byte plaintext selector-4 negotiation acknowledgement.
    #[must_use]
    pub fn encode(self) -> Vec<u8> {
        let mut group = GroupBuilder::new();
        group
            .i32(0, i32::try_from(self.channel_id).unwrap_or(i32::MAX))
            .i32(1, i32::try_from(self.mtu).unwrap_or(i32::MAX));
        group.finish_one_of(4)
    }

    /// Decodes a selector-4 negotiation acknowledgement.
    #[must_use]
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let frame = Frame::decode(bytes).ok()?;
        if frame.selector != 4 {
            return None;
        }
        let mut values = [None; 2];
        for field in frame.body?.fields() {
            let field = field.ok()?;
            if let Some(value) = values.get_mut(usize::from(field.tag)) {
                if field.kind != 3 || value.is_some() {
                    return None;
                }
                *value = Some(u32::from_be_bytes(field.value.try_into().ok()?));
            }
        }
        let [Some(channel_id), Some(mtu)] = values else {
            return None;
        };
        (channel_id != 0 && mtu != 0).then_some(Self { channel_id, mtu })
    }
}

/// Maximum `ChannelPayload::StreamData` chunk payload size (`0xfc50`), matching
/// `micontinuity_sdk`'s `ChannelImplBySocket::ContinueSend`.
pub const STREAM_DATA_CHUNK_LEN: usize = 64_592;

/// `UserInfo.platform_type` reported by macOS `micontinuity_sdk` (`5`).
pub const USER_INFO_PLATFORM_MACOS: u32 = 5;

/// 29-byte `UserInfo` field 5 (`system-data`) TLV advertised by macOS `micontinuity_sdk`
/// (`channel_mtu = 65280`, `support_sync_send = 1`, `support_sync_send_rtm = 1`).
pub const USER_INFO_SYSTEM_DATA: [u8; 29] = [
    0x01, 0x00, 0xff, 0xff, 0x00, 0x00, 0x00, 0x15, 0x00, 0x03, 0x00, 0x00, 0x00, 0x00, 0x00, 0x04,
    0x00, 0x00, 0xff, 0x00, 0x00, 0x06, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x01,
];

/// Event kind carried in `ChannelPayload::StreamEvent` (selector 2, tag 1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(i32)]
pub enum StreamEventType {
    /// Sender offers a new file stream (carries [`StreamSendMeta`]).
    StreamSend = 1,
    /// Receiver accepts the offered stream and is ready for `StreamData` chunks.
    Accepted = 2,
    /// Receiver finished writing the stream and confirmed completion.
    Succeeded = 3,
    /// Transfer failed on receiver or sender.
    Failed = 4,
    /// Transfer cancelled by either peer.
    Cancel = 5,
}

impl StreamEventType {
    /// Converts a raw wire `i32` into a [`StreamEventType`].
    #[must_use]
    pub const fn from_i32(raw: i32) -> Option<Self> {
        match raw {
            1 => Some(Self::StreamSend),
            2 => Some(Self::Accepted),
            3 => Some(Self::Succeeded),
            4 => Some(Self::Failed),
            5 => Some(Self::Cancel),
            _ => None,
        }
    }
}

/// File metadata nested inside `ChannelPayload::StreamEvent` when
/// `event_type == StreamEventType::StreamSend` (tag 2, nested `ONE_OF` selector 0).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamSendMeta {
    /// Total file length in bytes (`tag 0`, `i64`).
    pub total_length: i64,
    /// MIME / content type (`tag 1`, e.g. `"application/octet-stream"`).
    pub content_type: String,
    /// File basename (`tag 2`, UTF-8 bytes).
    pub file_name: String,
    /// Application-defined tag JSON (`tag 3`, e.g. `{"sessionId": ..., "count": ...}`).
    pub tag: String,
}

/// Application payload wrapped in `micont::channel::proto::ChannelFrame`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChannelPayload {
    /// Selector 1: raw byte packet (carries `TlvExpressFrame` for `miexpress`).
    Bytes(Vec<u8>),
    /// Selector 2: stream control event (`micont::channel` file streaming used by `synergy`).
    StreamEvent {
        /// Sender-assigned stream identifier (`tag 0`, `i32`).
        send_id: i32,
        /// Control event type (`tag 1`, `i32`).
        event_type: StreamEventType,
        /// Optional stream metadata present on [`StreamEventType::StreamSend`] (`tag 2`).
        meta: Option<StreamSendMeta>,
    },
    /// Selector 3: stream data chunk or EOF marker (`length == 0`, empty payload).
    StreamData {
        /// Stream identifier (`tag 0`, `i32`).
        send_id: i32,
        /// Byte offset of this chunk (`total_length` for EOF, `-1` cancel, `-2` error).
        offset: i64,
        /// Payload length (`0` marks EOF).
        length: i32,
        /// Raw chunk bytes (empty for EOF).
        payload: Vec<u8>,
    },
    /// Selector 5: typed message packet.
    Message {
        /// Message bytes.
        payload: Vec<u8>,
        /// 16-bit message type tag.
        message_type: u16,
    },
}

impl ChannelPayload {
    /// Serializes into a `ChannelFrame` TLV ready for `SocketPacket` (`81 04` / `82 58`).
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        match self {
            Self::Bytes(bytes) => {
                let mut group = GroupBuilder::new();
                group.bytes(0, bytes);
                group.finish_one_of(1)
            }
            Self::StreamEvent {
                send_id,
                event_type,
                meta,
            } => {
                let mut group = GroupBuilder::new();
                group.i32(0, *send_id).i32(1, *event_type as i32);
                if let Some(meta) = meta {
                    let mut inner = GroupBuilder::new();
                    inner
                        .i64(0, meta.total_length)
                        .bytes(1, meta.content_type.as_bytes())
                        .bytes(2, meta.file_name.as_bytes())
                        .bytes(3, meta.tag.as_bytes());
                    group.one_of_group(2, 0, &inner);
                } else {
                    group.empty_one_of(2);
                }
                group.finish_one_of(2)
            }
            Self::StreamData {
                send_id,
                offset,
                length,
                payload,
            } => {
                let mut group = GroupBuilder::new();
                group
                    .i32(0, *send_id)
                    .i64(1, *offset)
                    .i32(2, *length)
                    .bytes(3, payload);
                group.finish_one_of(3)
            }
            Self::Message {
                payload,
                message_type,
            } => {
                let mut group = GroupBuilder::new();
                group.bytes(0, payload).u16(1, *message_type);
                group.finish_one_of(5)
            }
        }
    }

    /// Decodes a `ChannelFrame` (`Bytes`, `StreamEvent`, `StreamData`, or `Message`).
    #[must_use]
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let frame = Frame::decode(bytes).ok()?;
        let body = frame.body?;
        match frame.selector {
            1 => {
                let mut payload = None;
                for field in body.fields() {
                    let field = field.ok()?;
                    if field.tag == 0 {
                        payload = Some(field.as_bytes()?.to_vec());
                    }
                }
                Some(Self::Bytes(payload?))
            }
            2 => {
                let mut send_id = None;
                let mut event_type = None;
                let mut meta = None;
                for field in body.fields() {
                    let field = field.ok()?;
                    match field.tag {
                        0 => send_id = Some(field.as_i32()?),
                        1 => event_type = StreamEventType::from_i32(field.as_i32()?),
                        2 => {
                            let (selector, child) = field.as_one_of()?;
                            if selector == 0
                                && let Some(group) = child
                            {
                                meta = Some(decode_stream_send_meta(group)?);
                            }
                        }
                        _ => {}
                    }
                }
                Some(Self::StreamEvent {
                    send_id: send_id?,
                    event_type: event_type?,
                    meta,
                })
            }
            3 => {
                let mut send_id = None;
                let mut offset = None;
                let mut length = None;
                let mut payload = Vec::new();
                for field in body.fields() {
                    let field = field.ok()?;
                    match field.tag {
                        0 => send_id = Some(field.as_i32()?),
                        1 => offset = Some(field.as_i64()?),
                        2 => length = Some(field.as_i32()?),
                        3 => payload = field.as_bytes()?.to_vec(),
                        _ => {}
                    }
                }
                Some(Self::StreamData {
                    send_id: send_id?,
                    offset: offset?,
                    length: length?,
                    payload,
                })
            }
            5 => {
                let mut payload = None;
                let mut message_type = None;
                for field in body.fields() {
                    let field = field.ok()?;
                    match field.tag {
                        0 => payload = Some(field.as_bytes()?.to_vec()),
                        1 => message_type = Some(field.as_u16()?),
                        _ => {}
                    }
                }
                Some(Self::Message {
                    payload: payload?,
                    message_type: message_type?,
                })
            }
            _ => None,
        }
    }
}

fn decode_stream_send_meta(group: crate::express_frame::Node<'_>) -> Option<StreamSendMeta> {
    let mut total_length = None;
    let mut content_type = String::new();
    let mut file_name = String::new();
    let mut tag = String::new();
    for sub in group.fields() {
        let sub = sub.ok()?;
        match sub.tag {
            0 => total_length = Some(sub.as_i64()?),
            1 => content_type = String::from_utf8_lossy(sub.as_bytes()?).into_owned(),
            2 => file_name = String::from_utf8_lossy(sub.as_bytes()?).into_owned(),
            3 => tag = String::from_utf8_lossy(sub.as_bytes()?).into_owned(),
            _ => {}
        }
    }
    Some(StreamSendMeta {
        total_length: total_length?,
        content_type,
        file_name,
        tag,
    })
}

/// Failure to read the file service's embedded port request or response.
#[derive(Debug, thiserror::Error)]
pub enum PortError {
    /// The service data or request body is not valid protobuf.
    #[error(transparent)]
    Protobuf(#[from] pb::PbError),
    /// The request or response lacked a required field.
    #[error("incomplete channel port negotiation message")]
    Incomplete,
}

/// The channel inputs supplied inside an authenticated logical request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortRequest {
    /// The channel ID chosen by the initiator.
    pub peer_channel: u32,
    /// AES transport key for the negotiated socket.
    pub transport_key: [u8; 32],
    /// Random input to the per-channel user secret.
    pub initiator_random: Vec<u8>,
}

impl PortRequest {
    /// Standalone v1 port request. Its third field identifies the existing
    /// logical connection, unlike the port in the inline quick-connect form.
    #[must_use]
    pub fn encode_control(&self, transaction: u64) -> Vec<u8> {
        let mut fields = Encoder::new();
        fields
            .varint(1, u64::from(self.peer_channel))
            .varint(2, 1)
            .varint(3, transaction)
            .bytes(4, &self.transport_key);
        port_command(2, fields.as_slice())
    }

    /// Parses a standalone request after authenticating the enclosing record.
    pub fn decode_control(bytes: &[u8], transaction: u64) -> Result<Self, PortError> {
        let fields = port_fields(bytes, 2)?;
        if pb::varint(&fields, 2) != Some(1) || pb::varint(&fields, 3) != Some(transaction) {
            return Err(PortError::Incomplete);
        }
        Ok(Self {
            peer_channel: positive_channel(&fields, 1)?,
            transport_key: pb::bytes(&fields, 4)
                .and_then(|bytes| bytes.try_into().ok())
                .ok_or(PortError::Incomplete)?,
            initiator_random: Vec::new(),
        })
    }

    /// Reads the optional quick-connect port request from a `UserInfo` message.
    pub fn from_user_info(user_info: &[u8]) -> Result<Option<Self>, PortError> {
        let user_info = pb::decode(user_info)?;
        let Some(request) = pb::bytes(&user_info, 10) else {
            return Ok(None);
        };
        let fields = pb::decode(request)?;
        let peer_channel = pb::varint(&fields, 1)
            .and_then(|value| u32::try_from(value).ok())
            .filter(|value| *value != 0)
            .ok_or(PortError::Incomplete)?;
        let transport_key = pb::bytes(&fields, 4)
            .and_then(|value| value.try_into().ok())
            .ok_or(PortError::Incomplete)?;
        let initiator_random = pb::bytes(&fields, 5)
            .filter(|value| !value.is_empty())
            .ok_or(PortError::Incomplete)?
            .to_vec();
        Ok(Some(Self {
            peer_channel,
            transport_key,
            initiator_random,
        }))
    }

    /// Encodes a quick-connect `PortRequest` embedded inside `UserInfo` field 10.
    #[must_use]
    pub fn to_user_info(&self, local_port: u16) -> Vec<u8> {
        self.to_user_info_with_app(local_port, 0, "")
    }

    /// Encodes a quick-connect `PortRequest` embedded inside `UserInfo`,
    /// including the initiator `platform_type` (field 1) and `app_id` (field 2).
    #[must_use]
    pub fn to_user_info_with_app(
        &self,
        local_port: u16,
        platform_type: u32,
        app_id: &str,
    ) -> Vec<u8> {
        self.to_user_info_with_system_data(local_port, platform_type, app_id, &[])
    }

    /// Encodes a quick-connect `PortRequest` embedded inside `UserInfo`,
    /// including `platform_type` (field 1), `app_id` (field 2), optional
    /// `system-data` TLV (field 5) and sync-send capability flag (field 6 = 1).
    #[must_use]
    pub fn to_user_info_with_system_data(
        &self,
        local_port: u16,
        platform_type: u32,
        app_id: &str,
        system_data: &[u8],
    ) -> Vec<u8> {
        let mut request = Encoder::new();
        request
            .varint(1, u64::from(self.peer_channel))
            .varint(2, 4)
            .varint(3, u64::from(local_port))
            .bytes(4, &self.transport_key)
            .bytes(5, &self.initiator_random);
        let mut user_info = Encoder::new();
        if platform_type != 0 {
            user_info.varint(1, u64::from(platform_type));
        }
        if !app_id.is_empty() {
            user_info.text(2, app_id);
        }
        if !system_data.is_empty() {
            user_info.bytes(5, system_data);
            user_info.varint(6, 1);
        }
        user_info.bytes(10, request.as_slice());
        user_info.into_vec()
    }
}

fn positive_channel(fields: &[pb::DecodedField], number: u32) -> Result<u32, PortError> {
    pb::varint(fields, number)
        .and_then(|value| u32::try_from(value).ok())
        .filter(|value| *value != 0)
        .ok_or(PortError::Incomplete)
}

fn port_fields(bytes: &[u8], kind: u8) -> Result<Vec<pb::DecodedField>, PortError> {
    if bytes.len() < 16
        || bytes[0] != 16
        || bytes[2] != kind
        || bytes[3] != 16
        || usize::from(u16::from_be_bytes([bytes[4], bytes[5]])) != bytes.len()
    {
        return Err(PortError::Incomplete);
    }
    Ok(pb::decode(&bytes[16..])?)
}

fn port_command(kind: u8, body: &[u8]) -> Vec<u8> {
    let mut header = [0; 16];
    header[0] = 16;
    header[2] = kind;
    header[3] = 16;
    let total = u16::try_from(16 + body.len()).expect("bounded port command length");
    header[4..6].copy_from_slice(&total.to_be_bytes());
    [header.as_slice(), body].concat()
}

/// Port information carried inside a protected SDK or Networking record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortResponse {
    /// Initiator channel ID echoed back.
    pub peer_channel: u32,
    /// Responder's local channel ID.
    pub local_channel: u32,
    /// Responder's secondary UDP/KCP port.
    pub local_port: u16,
    /// Responder random contribution, absent in standalone v1 replies.
    pub responder_random: Vec<u8>,
}

impl PortResponse {
    /// Decodes a `port_response` payload (including its 16-byte command header).
    pub fn decode(bytes: &[u8]) -> Result<Self, PortError> {
        let fields = port_fields(bytes, 3)?;
        let peer_channel = positive_channel(&fields, 1)?;
        let local_channel = positive_channel(&fields, 2)?;
        let local_port = pb::varint(&fields, 3)
            .and_then(|v| u16::try_from(v).ok())
            .filter(|v| *v != 0)
            .ok_or(PortError::Incomplete)?;
        let responder_random = match pb::bytes(&fields, 7) {
            Some(bytes) if !bytes.is_empty() => bytes.to_vec(),
            None if pb::varint(&fields, 5) == Some(1) => Vec::new(),
            _ => return Err(PortError::Incomplete),
        };
        Ok(Self {
            peer_channel,
            local_channel,
            local_port,
            responder_random,
        })
    }
}

/// Encodes a successful port response, including its 16-byte channel header.
#[must_use]
pub fn port_response(
    peer_channel: u32,
    local_channel: u32,
    local_port: u16,
    responder_random: &[u8; 32],
) -> Vec<u8> {
    let mut body = response_fields(peer_channel, local_channel, local_port);
    body.bytes(7, responder_random);
    port_command(3, body.as_slice())
}

/// Replies to a standalone v1 port request without a quick-connect random field.
#[must_use]
pub fn port_response_v1(peer_channel: u32, local_channel: u32, local_port: u16) -> Vec<u8> {
    port_command(
        3,
        response_fields(peer_channel, local_channel, local_port).as_slice(),
    )
}

fn response_fields(peer_channel: u32, local_channel: u32, local_port: u16) -> Encoder {
    let mut body = Encoder::new();
    body.varint(1, u64::from(peer_channel))
        .varint(2, u64::from(local_channel))
        .varint(3, u64::from(local_port))
        .varint(5, 1);
    body
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn standalone_ports_bind_the_transaction_and_allow_v1_without_random() {
        let request = PortRequest {
            peer_channel: 17,
            transport_key: [0x42; 32],
            initiator_random: Vec::new(),
        };
        let raw = request.encode_control(9001);
        assert_eq!(PortRequest::decode_control(&raw, 9001).unwrap(), request);
        assert!(PortRequest::decode_control(&raw, 9002).is_err());
        assert!(PortResponse::decode(&raw).is_err());
        let response = port_response_v1(17, 4, 45678);
        let parsed = PortResponse::decode(&response).unwrap();
        assert_eq!(
            (parsed.peer_channel, parsed.local_channel, parsed.local_port),
            (17, 4, 45678)
        );
        assert_eq!(parsed.responder_random, [] as [u8; 0]);
        assert!(PortResponse::decode(&port_response_v1(17, 4, 0)).is_err());
        assert!(PortResponse::decode(&port_response_v1(0, 4, 45678)).is_err());
        assert!(PortResponse::decode(&response[..response.len() - 1]).is_err());
        let mut wrong_version = response;
        *wrong_version.last_mut().unwrap() = 2;
        assert!(PortResponse::decode(&wrong_version).is_err());
    }

    #[test]
    fn decodes_and_encodes_the_sdk_socket_negotiation_fixture() {
        let frame = b"\x01\x01\xff\xff\x00\x00\x00\x2e\x00\x00\x01\x00\x00\x00\x00\x00\x00\x24\x00\x03\x00\x00\x00\x00\x00\x04\x00\x00\x01\x3c\x00\x03\x00\x01\x00\x00\x00\x04\x00\x00\x00\x01\x00\x03\x00\x02\x00\x00\x00\x04\x00\x00\xff\x00";
        let expected = SocketNegotiation {
            target_channel: 316,
            sync_send: true,
            mtu: 65_280,
        };
        assert_eq!(SocketNegotiation::decode(frame), Some(expected));
        assert_eq!(expected.encode(), frame);
        assert!(SocketNegotiation::decode(&frame[..frame.len() - 1]).is_none());
    }

    #[test]
    fn matches_the_captured_socket_negotiation_response() {
        // Captured selector-4 reply from exploration-report.md §6.3e (42 bytes).
        let reply = SocketNegotiationResponse {
            channel_id: 0xc4,
            mtu: DEFAULT_CHANNEL_MTU,
        };
        let encoded = reply.encode();
        assert_eq!(encoded.len(), 42);
        assert_eq!(
            &encoded[..30],
            b"\x01\x01\xff\xff\x00\x00\x00\x22\x00\x04\x01\x00\x00\x04\x00\x00\x00\x18\x00\x03\x00\x00\x00\x00\x00\x04\x00\x00\x00\xc4"
        );
        assert_eq!(SocketNegotiationResponse::decode(&encoded), Some(reply));
    }

    #[test]
    fn channel_bytes_frame_adds_exactly_26_bytes() {
        let express = vec![0xaa; 108];
        let wrapped = ChannelPayload::Bytes(express.clone()).encode();
        assert_eq!(wrapped.len(), 134);
        assert_eq!(
            ChannelPayload::decode(&wrapped),
            Some(ChannelPayload::Bytes(express))
        );
    }

    #[test]
    fn reads_the_sdk_quick_connect_port_request_fixture() {
        let mut body = b"\x08\x56\x10\x04\x18\xb9\x60\x22\x20".to_vec();
        body.extend_from_slice(&[0x42; 32]);
        body.extend_from_slice(b"\x2a\x04caps");
        let mut user_info = Encoder::new();
        user_info.bytes(10, &body);
        let request = PortRequest::from_user_info(user_info.as_slice())
            .unwrap()
            .unwrap();
        assert_eq!(request.peer_channel, 86);
        assert_eq!(request.transport_key, [0x42; 32]);
        assert_eq!(request.initiator_random, b"caps");
        assert_eq!(request.to_user_info(12_345), user_info.as_slice());
        let with_app = request.to_user_info_with_app(12_345, 2, "com.xiaomi.hyperConnect");
        let parsed = pb::decode(&with_app).unwrap();
        assert_eq!(pb::varint(&parsed, 1), Some(2));
        assert_eq!(
            pb::bytes(&parsed, 2),
            Some(b"com.xiaomi.hyperConnect".as_slice())
        );
        assert_eq!(
            PortRequest::from_user_info(&with_app).unwrap(),
            Some(request)
        );
        assert!(PortRequest::from_user_info(&[]).unwrap().is_none());
    }

    #[test]
    fn matches_the_sdk_channel_port_response_fixture() {
        let mut expected = b"\x10\x00\x03\x10\x00\x3b\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x08\x0b\x10\x16\x18\xb9\x60\x28\x01\x3a\x20".to_vec();
        expected.extend_from_slice(&[0x42; 32]);
        assert_eq!(port_response(11, 22, 12_345, &[0x42; 32]), expected);
        let decoded = PortResponse::decode(&expected).unwrap();
        assert_eq!(decoded.peer_channel, 11);
        assert_eq!(decoded.local_channel, 22);
        assert_eq!(decoded.local_port, 12_345);
        assert_eq!(decoded.responder_random, vec![0x42; 32]);
    }

    #[test]
    fn round_trips_stream_event_and_stream_data_frames() {
        let send_ev = ChannelPayload::StreamEvent {
            send_id: 7,
            event_type: StreamEventType::StreamSend,
            meta: Some(StreamSendMeta {
                total_length: 123_456,
                file_name: "photo.jpg".to_owned(),
                content_type: "application/octet-stream".to_owned(),
                tag: "{\n    \"sessionId\": 99,\n    \"count\": 1\n}".to_owned(),
            }),
        };
        let encoded = send_ev.encode();
        // Verify tag 1 = content_type and tag 2 = file_name on the wire (matches micont::channel::PacketInfo).
        let ct_pos = encoded
            .windows(b"application/octet-stream".len())
            .position(|w| w == b"application/octet-stream")
            .unwrap();
        let name_pos = encoded
            .windows(b"photo.jpg".len())
            .position(|w| w == b"photo.jpg")
            .unwrap();
        assert!(ct_pos < name_pos);
        assert_eq!(ChannelPayload::decode(&encoded), Some(send_ev));

        let accepted = ChannelPayload::StreamEvent {
            send_id: 7,
            event_type: StreamEventType::Accepted,
            meta: None,
        };
        let acc_bytes = accepted.encode();
        // Verify trailing unset ONE_OF: 01 01 00 02 00 00 00 02 ff ff
        assert!(acc_bytes.ends_with(&[0x01, 0x01, 0x00, 0x02, 0x00, 0x00, 0x00, 0x02, 0xff, 0xff]));
        assert_eq!(ChannelPayload::decode(&acc_bytes), Some(accepted));

        let chunk = ChannelPayload::StreamData {
            send_id: 7,
            offset: 64_592,
            length: 4,
            payload: b"test".to_vec(),
        };
        assert_eq!(ChannelPayload::decode(&chunk.encode()), Some(chunk));

        let eof = ChannelPayload::StreamData {
            send_id: 7,
            offset: 123_456,
            length: 0,
            payload: Vec::new(),
        };
        assert_eq!(ChannelPayload::decode(&eof.encode()), Some(eof));
    }

    #[test]
    fn encodes_macos_user_info_with_system_data() {
        let request = PortRequest {
            peer_channel: 2,
            transport_key: [0x11; 32],
            initiator_random: vec![0x22; 32],
        };
        let raw = request.to_user_info_with_system_data(
            0,
            USER_INFO_PLATFORM_MACOS,
            "com.xiaomi.hyperConnect",
            &USER_INFO_SYSTEM_DATA,
        );
        let parsed = pb::decode(&raw).unwrap();
        assert_eq!(pb::varint(&parsed, 1), Some(5));
        assert_eq!(
            pb::bytes(&parsed, 2),
            Some(b"com.xiaomi.hyperConnect".as_slice())
        );
        assert_eq!(
            pb::bytes(&parsed, 5),
            Some(USER_INFO_SYSTEM_DATA.as_slice())
        );
        assert_eq!(pb::varint(&parsed, 6), Some(1));
        assert_eq!(PortRequest::from_user_info(&raw).unwrap(), Some(request));
    }
}
