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

/// Application payload wrapped in `micont::channel::proto::ChannelFrame`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChannelPayload {
    /// Selector 1: raw byte packet (carries `TlvExpressFrame` for `miexpress`).
    Bytes(Vec<u8>),
    /// Selector 5: typed message packet.
    Message {
        /// Message bytes.
        payload: Vec<u8>,
        /// 16-bit message type tag.
        message_type: u16,
    },
}

impl ChannelPayload {
    /// Serializes into a `ChannelFrame` TLV ready for `FragmentUtils` (`82 58`).
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        match self {
            Self::Bytes(bytes) => {
                let mut group = GroupBuilder::new();
                group.bytes(0, bytes);
                group.finish_one_of(1)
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

    /// Decodes a selector-1 (`Bytes`) or selector-5 (`Message`) `ChannelFrame`.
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
        user_info.bytes(10, request.as_slice());
        user_info.into_vec()
    }
}

/// Decoded responder port response carried inside a kind-41 protected control frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortResponse {
    /// Initiator channel ID echoed back.
    pub peer_channel: u32,
    /// Responder's local channel ID.
    pub local_channel: u32,
    /// Responder's secondary UDP/KCP port.
    pub local_port: u16,
    /// Responder's 32-byte random contribution to `user_secret_key`.
    pub responder_random: Vec<u8>,
}

impl PortResponse {
    /// Decodes a `port_response` payload (including its 16-byte command header).
    pub fn decode(bytes: &[u8]) -> Result<Self, PortError> {
        if bytes.len() < 16 || bytes[0] != 16 || bytes[2] != 3 || bytes[3] != 16 {
            return Err(PortError::Incomplete);
        }
        let declared = usize::from(u16::from_be_bytes([bytes[4], bytes[5]]));
        if declared != bytes.len() {
            return Err(PortError::Incomplete);
        }
        let fields = pb::decode(&bytes[16..])?;
        let peer_channel = pb::varint(&fields, 1)
            .and_then(|v| u32::try_from(v).ok())
            .ok_or(PortError::Incomplete)?;
        let local_channel = pb::varint(&fields, 2)
            .and_then(|v| u32::try_from(v).ok())
            .filter(|v| *v != 0)
            .ok_or(PortError::Incomplete)?;
        let local_port = pb::varint(&fields, 3)
            .and_then(|v| u16::try_from(v).ok())
            .filter(|v| *v != 0)
            .ok_or(PortError::Incomplete)?;
        let responder_random = pb::bytes(&fields, 7)
            .filter(|v| !v.is_empty())
            .ok_or(PortError::Incomplete)?
            .to_vec();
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
    let mut body = Encoder::new();
    body.varint(1, u64::from(peer_channel))
        .varint(2, u64::from(local_channel))
        .varint(3, u64::from(local_port))
        .varint(5, 1)
        .bytes(7, responder_random);
    // The command sends the response as type 3 with a 16-byte header and a
    // big-endian total length. All reserved bytes are zero.
    let mut prefix = [0; 16];
    prefix[0] = 16;
    prefix[2] = 3;
    prefix[3] = 16;
    let total = u16::try_from(16 + body.as_slice().len()).expect("bounded port response length");
    prefix[4..6].copy_from_slice(&total.to_be_bytes());
    [prefix.as_slice(), body.as_slice()].concat()
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
