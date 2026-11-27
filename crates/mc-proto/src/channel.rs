//! The service data carried by Lyra's logical connection during port negotiation.

use crate::pb::{self, Encoder};

/// Failure to read the file service's embedded port request.
#[derive(Debug, thiserror::Error)]
pub enum PortError {
    /// The service data or request body is not valid protobuf.
    #[error(transparent)]
    Protobuf(#[from] pb::PbError),
    /// The request lacked a channel ID, transport key, or initiator random bytes.
    #[error("incomplete channel port request")]
    Incomplete,
}

/// The channel inputs supplied inside an authenticated logical request.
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
        assert!(PortRequest::from_user_info(&[]).unwrap().is_none());
    }

    #[test]
    fn matches_the_sdk_channel_port_response_fixture() {
        let mut expected = b"\x10\x00\x03\x10\x00\x3b\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x08\x0b\x10\x16\x18\xb9\x60\x28\x01\x3a\x20".to_vec();
        expected.extend_from_slice(&[0x42; 32]);
        assert_eq!(port_response(11, 22, 12_345, &[0x42; 32]), expected);
    }
}
