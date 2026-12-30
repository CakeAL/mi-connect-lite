//! Decrypted kind-17 logical connection messages.
//!
//! The field layout was checked against the arm64 SDK's builders and serializer
//! with synthetic service data. The application's private payload travels as bytes.

use crate::pb::{self, Encoder};

/// Failure decoding a logical connection request.
#[derive(Debug, thiserror::Error)]
pub enum RequestError {
    /// The message is malformed.
    #[error(transparent)]
    Protobuf(#[from] pb::PbError),
    /// The envelope does not contain a connection request.
    #[error("expected a logical connection request")]
    WrongFrame,
    /// The request contains no valid service name.
    #[error("logical connection request is missing a valid service name")]
    MissingService,
}

/// The application service and confirmation data carried by a logical request.
pub struct ConnectionRequest {
    /// Name of the service that should receive the request.
    pub service: String,
    /// Service-defined request data.
    pub private_data: Vec<u8>,
}

impl ConnectionRequest {
    /// Encodes a logical connection request matching the arm64 SDK serializer.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        self.encode_with_confirm(true)
    }

    /// Encodes a logical connection request with explicit `further_confirm` control
    /// (`false` is used by the `00150323` same-account mesh service).
    #[must_use]
    pub fn encode_with_confirm(&self, further_confirm: bool) -> Vec<u8> {
        let mut inner = Encoder::new();
        inner.varint(1, 1).text(2, &self.service);
        if !self.private_data.is_empty() {
            inner.bytes(3, &self.private_data);
        }
        if further_confirm {
            inner.varint(4, 1);
        }
        inner.varint(5, 10_000).varint(7, 1);
        let mut outer = Encoder::new();
        outer.varint(1, 1).bytes(2, inner.as_slice());
        outer.into_vec()
    }

    /// Decodes a request after its protected record has authenticated.
    pub fn decode(plaintext: &[u8]) -> Result<Self, RequestError> {
        let fields = pb::decode(plaintext)?;
        if pb::varint(&fields, 1) != Some(1) {
            return Err(RequestError::WrongFrame);
        }
        let fields = pb::decode(pb::bytes(&fields, 2).ok_or(RequestError::WrongFrame)?)?;
        let service = pb::bytes(&fields, 2)
            .and_then(|value| std::str::from_utf8(value).ok())
            .filter(|value| !value.is_empty())
            .ok_or(RequestError::MissingService)?
            .to_owned();
        let private_data = pb::bytes(&fields, 3).unwrap_or_default().to_vec();
        Ok(Self {
            service,
            private_data,
        })
    }
}

/// Encodes the SDK's logical response format with a decision and service data.
#[must_use]
pub fn connection_response(status: u32, private_data: &[u8]) -> Vec<u8> {
    let mut options = Encoder::new();
    options.varint(1, 1);
    let mut body = Encoder::new();
    if status != 0 {
        body.varint(1, u64::from(status));
    }
    if !private_data.is_empty() {
        body.bytes(2, private_data);
    }
    body.varint(3, 1).bytes(4, options.as_slice());
    let mut inner = Encoder::new();
    inner.varint(1, 2).bytes(3, body.as_slice());
    inner.into_vec()
}

/// Decodes the responder's status code and optional private data from a logical response.
pub fn connection_response_status(plaintext: &[u8]) -> Result<(u32, Vec<u8>), RequestError> {
    let fields = pb::decode(plaintext)?;
    if pb::varint(&fields, 1) != Some(2) {
        return Err(RequestError::WrongFrame);
    }
    let body = pb::decode(pb::bytes(&fields, 3).ok_or(RequestError::WrongFrame)?)?;
    let status = u32::try_from(pb::varint(&body, 1).unwrap_or_default())
        .map_err(|_| RequestError::WrongFrame)?;
    let private_data = pb::bytes(&body, 2).unwrap_or_default().to_vec();
    Ok((status, private_data))
}

/// Encodes the initiator's logical response acknowledgement (`status = 0` produces `08 03 22 00`).
#[must_use]
pub fn response_ack(status: u32) -> Vec<u8> {
    let mut ack = Encoder::new();
    if status != 0 {
        ack.varint(1, u64::from(status));
    }
    let mut outer = Encoder::new();
    outer.varint(1, 3).bytes(4, ack.as_slice());
    outer.into_vec()
}

/// Extracts the status of a logical response acknowledgement.
pub fn response_ack_status(plaintext: &[u8]) -> Result<u32, RequestError> {
    let fields = pb::decode(plaintext)?;
    if pb::varint(&fields, 1) != Some(3) {
        return Err(RequestError::WrongFrame);
    }
    let ack = pb::decode(pb::bytes(&fields, 4).ok_or(RequestError::WrongFrame)?)?;
    u32::try_from(pb::varint(&ack, 1).unwrap_or_default()).map_err(|_| RequestError::WrongFrame)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_service_and_private_data_from_the_sdk_request() {
        let encoded = b"\x08\x01\x12\x49\x08\x01\x12\x2bcom.xiaomi.hyperConnect:miLyraShareTransfer\x1a\x11synthetic request\x20\x01\x28\x90\x4e\x38\x01";
        let request = ConnectionRequest::decode(encoded).unwrap();
        assert_eq!(
            request.service,
            "com.xiaomi.hyperConnect:miLyraShareTransfer"
        );
        assert_eq!(request.private_data, b"synthetic request");
        assert_eq!(request.encode(), encoded);
        assert!(matches!(
            ConnectionRequest::decode(b"\x08\x03\x22\x00"),
            Err(RequestError::WrongFrame)
        ));
    }

    #[test]
    fn matches_the_sdk_response_with_synthetic_service_data() {
        let expected = b"\x08\x02\x1a\x1a\x12\x12synthetic response\x18\x01\x22\x02\x08\x01";
        assert_eq!(connection_response(0, b"synthetic response"), expected);
        assert_eq!(
            connection_response_status(expected).unwrap(),
            (0, b"synthetic response".to_vec())
        );
        assert_eq!(response_ack(0), b"\x08\x03\x22\x00");
        assert_eq!(response_ack_status(b"\x08\x03\x22\x00").unwrap(), 0);
    }
}
