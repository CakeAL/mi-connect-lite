//! The service announcements a link carries.
//!
//! Envelope kind 17 turns out to be the plaintext control channel, and one of the
//! things it carries is the list of services a device offers. Decoded from a
//! capture, a single service looks like this:
//!
//! ```text
//! envelope        11 04 <length>              kind 17, version 4
//!   field 2 {
//!     field 1 {
//!       field 1   4                           sequence or type
//!       field 3   timestamp
//!       field 5 {
//!         field 1 5
//!         field 6 {                            one service
//!           field 1  10000                     a limit
//!           field 2  16
//!           field 3  25
//!           field 4  "com.milink.service:universalClipboard"
//!           field 5  { field 1: 8 bytes, field 2: 32 bytes }   a key
//!           field 6  opaque bytes
//!         }
//!       }
//!     }
//!   }
//! ```
//!
//! Service names are `<package>:<service>`, the same shape
//! `mc_proto::express::ServiceName` models: `com.milink.service:universalClipboard`
//! for the clipboard and `com.xiaomi.mirror:RecentApps` for screen mirroring were
//! both observed.
//!
//! The key in field 5 and the block in field 6 are carried as bytes. Their use is
//! not established, and the block looks like it may be encrypted — it has no
//! structure a parser can follow.

use crate::express::ServiceName;
use crate::pb;

/// Envelope kind the announcements travel in.
pub const KIND: u8 = 17;

/// Envelope version.
pub const VERSION: u8 = 4;

/// Length of an uncompressed elliptic-curve point: one marker byte and two
/// coordinates.
pub const EC_POINT_LEN: usize = 65;

/// Byte that marks an uncompressed curve point.
pub const EC_UNCOMPRESSED: u8 = 0x04;

/// How many distinct byte values a 64-byte coordinate must contain to be believed.
///
/// A real coordinate has around sixty; a run of structured message bytes has far
/// fewer.
pub const MIN_POINT_ENTROPY: usize = 48;

/// One service a device offers.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Service {
    /// Field 1 — observed as 10000 on every service.
    pub limit: u64,
    /// Field 2 — observed as 16.
    pub medium: u64,
    /// Field 3 — observed as 25.
    pub capability: u64,
    /// Field 4 — the service name, `<package>:<service>`.
    pub name: String,
    /// Field 5 — an eight-byte id and a thirty-two byte value.
    pub key: Option<ServiceKey>,
    /// Field 6 — bytes with no known structure.
    pub payload: Vec<u8>,
}

/// The key block that travels with a service.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceKey {
    /// Field 1 — eight bytes.
    pub id: Vec<u8>,
    /// Field 2 — thirty-two bytes.
    pub value: Vec<u8>,
}

/// Requests observed in the phone-initiated file-offer exchange.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileAuthRequest {
    /// The initiator's initial status query, after the offer acknowledgement.
    Status,
    /// The initiator's public-key message, after the signed-out response.
    Key(FileKeyMaterial),
}

/// Responses observed in the file-offer authentication exchange.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileAuthResponse {
    /// The responder's status reply code (`1` = logged in, `203` = not logged in).
    Status(u64),
    /// The responder's public-key message carrying its random and P-256 point.
    Key(FileKeyMaterial),
}

/// Public inputs to the phone-initiated key agreement.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileKeyMaterial {
    /// The initiator's random contribution to the key derivation.
    pub random: [u8; 32],
    /// The initiator's uncompressed P-256 public point.
    pub point: [u8; EC_POINT_LEN],
}

fn parse_file_auth(bytes: &[u8]) -> (Option<FileAuthRequest>, Option<FileAuthResponse>) {
    let Ok(wrapper) = pb::decode(bytes) else {
        return (None, None);
    };
    let Some(auth_bytes) = pb::bytes(&wrapper, 2) else {
        return (None, None);
    };
    let Ok(auth) = pb::decode(auth_bytes) else {
        return (None, None);
    };
    let (Some(a1), Some(a2)) = (pb::varint(&auth, 1), pb::varint(&auth, 2)) else {
        return (None, None);
    };
    match (a1, a2) {
        (6, 4) => {
            let ok = pb::bytes(&auth, 6)
                .and_then(|b| pb::decode(b).ok())
                .is_some_and(|req| pb::varint(&req, 1) == Some(1));
            (ok.then_some(FileAuthRequest::Status), None)
        }
        (6, 1) => {
            let code = pb::bytes(&auth, 3)
                .and_then(|b| pb::decode(b).ok())
                .and_then(|reply| pb::varint(&reply, 1));
            (None, code.map(FileAuthResponse::Status))
        }
        (5, 6) => {
            let Some(exchange) = pb::bytes(&auth, 8).and_then(|b| pb::decode(b).ok()) else {
                return (None, None);
            };
            let Some(role) = pb::varint(&exchange, 1) else {
                return (None, None);
            };
            let container_field = match role {
                1 => 2,
                2 => 3,
                _ => return (None, None),
            };
            let Some(material) = pb::bytes(&exchange, container_field)
                .and_then(|b| pb::decode(b).ok())
                .and_then(|c| pb::bytes(&c, 1).and_then(|b| pb::decode(b).ok()))
            else {
                return (None, None);
            };
            let Some(key) = pb::bytes(&material, 5).and_then(|b| pb::decode(b).ok()) else {
                return (None, None);
            };
            let Some(random) = pb::bytes(&material, 2).and_then(|b| b.try_into().ok()) else {
                return (None, None);
            };
            let Some(point): Option<[u8; EC_POINT_LEN]> =
                pb::bytes(&key, 2).and_then(|b| b.try_into().ok())
            else {
                return (None, None);
            };
            let valid = pb::varint(&material, 1) == Some(1)
                && pb::varint(&material, 3) == Some(32)
                && pb::varint(&material, 4) == Some(2)
                && pb::varint(&key, 1) == Some(1)
                && point[0] == EC_UNCOMPRESSED;
            if !valid {
                return (None, None);
            }
            let km = FileKeyMaterial { random, point };
            if role == 1 {
                (Some(FileAuthRequest::Key(km)), None)
            } else {
                (None, Some(FileAuthResponse::Key(km)))
            }
        }
        _ => (None, None),
    }
}

/// A parsed announcement message.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Announcement {
    /// The message category, field 1 of the wrapper.
    pub category: u64,
    /// Wrapper field 3. In the phone-initiated file exchange all replies echo
    /// the same value, so that path treats it as a transaction identifier.
    pub sent_at: u64,
    /// Field 1 of the inner wrapper.
    pub sequence: u64,
    /// Services carried by this message.
    pub services: Vec<Service>,
    /// A recognized file-offer authentication request.
    pub file_auth_request: Option<FileAuthRequest>,
    /// A recognized file-offer authentication response.
    pub file_auth_response: Option<FileAuthResponse>,
    /// Opaque body field 5 when wrapper field 4 marks it protected.
    pub protected_body: Option<Vec<u8>>,
    /// The message as received, for the parts that are not decoded into fields.
    pub raw: Vec<u8>,
}

/// Something in an announcement did not match what the capture shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum AnnouncementError {
    /// The envelope was not an announcement.
    #[error("not an announcement envelope")]
    NotAnnouncement,
    /// The protobuf could not be decoded.
    #[error("announcement body is not protobuf")]
    NotProtobuf,
}

/// Reads a field as a varint, or zero.
fn as_varint(value: &pb::Field) -> u64 {
    match value {
        pb::Field::Varint(number) => *number,
        _ => 0,
    }
}

/// Reads a field as bytes.
fn as_bytes(value: &pb::Field) -> Vec<u8> {
    match value {
        pb::Field::Bytes(bytes) => bytes.clone(),
        pb::Field::Text(text) => text.clone().into_bytes(),
        pb::Field::Varint(_) => Vec::new(),
    }
}

/// Reads a field as text.
fn as_text(value: &pb::Field) -> String {
    match value {
        pb::Field::Text(text) => text.clone(),
        pb::Field::Bytes(bytes) => String::from_utf8_lossy(bytes).into_owned(),
        pb::Field::Varint(_) => String::new(),
    }
}

impl Service {
    /// Parses one service block.
    fn parse(bytes: &[u8]) -> Result<Self, AnnouncementError> {
        let mut service = Self::default();
        for field in pb::decode(bytes).map_err(|_| AnnouncementError::NotProtobuf)? {
            match field.number {
                1 => service.limit = as_varint(&field.value),
                2 => service.medium = as_varint(&field.value),
                3 => service.capability = as_varint(&field.value),
                4 => service.name = as_text(&field.value),
                5 => {
                    let mut key = ServiceKey {
                        id: Vec::new(),
                        value: Vec::new(),
                    };
                    for part in pb::decode(&as_bytes(&field.value))
                        .map_err(|_| AnnouncementError::NotProtobuf)?
                    {
                        match part.number {
                            1 => key.id = as_bytes(&part.value),
                            2 => key.value = as_bytes(&part.value),
                            _ => {}
                        }
                    }
                    service.key = Some(key);
                }
                6 => service.payload = as_bytes(&field.value),
                _ => {}
            }
        }
        Ok(service)
    }

    /// The service name, when it parses as one.
    #[must_use]
    pub fn service_name(&self) -> Option<ServiceName> {
        ServiceName::parse(&self.name)
    }
}

impl Announcement {
    /// Parses an announcement, envelope included.
    pub fn parse(bytes: &[u8]) -> Result<Self, AnnouncementError> {
        if bytes.len() < 4 || bytes[0] != KIND || bytes[1] != VERSION {
            return Err(AnnouncementError::NotAnnouncement);
        }
        let outer = pb::decode(&bytes[4..]).map_err(|_| AnnouncementError::NotProtobuf)?;
        let mut announcement = Self {
            raw: bytes.to_vec(),
            ..Self::default()
        };

        for field in &outer {
            if field.number != 2 {
                continue;
            }
            let wrapper =
                pb::decode(&as_bytes(&field.value)).map_err(|_| AnnouncementError::NotProtobuf)?;
            // The capture nests one level deeper than this: field 2 wraps field 1,
            // which is the block carrying the sequence, the timestamp and the
            // service group.
            let nested = wrapper
                .iter()
                .find(|entry| entry.number == 1)
                .ok_or(AnnouncementError::NotProtobuf)?;
            let body =
                pb::decode(&as_bytes(&nested.value)).map_err(|_| AnnouncementError::NotProtobuf)?;
            let protected = pb::varint(&body, 4) == Some(1);
            for inner in &body {
                match inner.number {
                    1 => announcement.sequence = as_varint(&inner.value),
                    3 => announcement.sent_at = as_varint(&inner.value),
                    5 if protected => {
                        announcement.protected_body = pb::bytes(&body, 5).map(<[u8]>::to_vec);
                    }
                    5 => {
                        let group = pb::decode(&as_bytes(&inner.value))
                            .map_err(|_| AnnouncementError::NotProtobuf)?;
                        for entry in &group {
                            match entry.number {
                                1 => announcement.category = as_varint(&entry.value),
                                6 => {
                                    announcement
                                        .services
                                        .push(Service::parse(&as_bytes(&entry.value))?);
                                }
                                7 => {
                                    let (req, resp) = parse_file_auth(&as_bytes(&entry.value));
                                    announcement.file_auth_request = req;
                                    announcement.file_auth_response = resp;
                                }
                                _ => {}
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        Ok(announcement)
    }

    /// A 65-byte uncompressed curve point found anywhere in the message.
    ///
    /// The phone publishes one in a captured announcement, and the Mac's reply
    /// carries none because the phone already knows it. Accepting a transfer is
    /// therefore authorising a device key, which is why exposing it matters: a
    /// client with a key of its own would be asking for the same single click.
    ///
    /// This scans rather than walking fields, because the point sits inside a block
    /// whose nesting is not decoded. It returns the first plausible point, which is
    /// unambiguous because a 65-byte run starting with 0x04 almost never occurs by
    /// chance.
    #[must_use]
    pub fn device_key(&self) -> Option<[u8; EC_POINT_LEN]> {
        // A point's coordinates look random; the message around them does not. That
        // matters because the envelope header itself starts with byte 0x04 (the
        // version), so a plain prefix match finds the header first.
        self.raw
            .windows(EC_POINT_LEN)
            .filter(|window| window[0] == EC_UNCOMPRESSED)
            .find(|window| {
                let distinct: std::collections::BTreeSet<&u8> = window[1..].iter().collect();
                distinct.len() >= MIN_POINT_ENTROPY
            })
            .and_then(|window| window.try_into().ok())
    }

    /// The announced service names.
    #[must_use]
    pub fn names(&self) -> Vec<&str> {
        self.services
            .iter()
            .map(|service| service.name.as_str())
            .filter(|name| !name.is_empty())
            .collect()
    }
}

/// Builds the announcement a peer sends when it answers a service offer.
///
/// The shape is copied field for field from the vendor app's reply: the outer kind
/// 17 envelope, three levels of wrapping, and at the bottom
///
/// ```text
/// 5 { 1: 6, 7 { 1: 8, 2 { 1: 5, 2: 6, 8 { 1: 2, 3 { 1: { 1: 1, 2: digest, 3: 32,
///                                                      4: 2, 5 { 1: 1, 2: point } } } } } } }
/// ```
///
/// `digest` and `point` are the two things a peer has to check: a 32-byte value the
/// app sends alongside the key, and the 65-byte uncompressed public key itself.
#[must_use]
pub fn build_key_reply(digest: &[u8; 32], point: &[u8; EC_POINT_LEN], sent_at: u64) -> Vec<u8> {
    build_key_message(digest, point, sent_at, 8)
}

/// Builds the responder's public-key message in the phone-initiated file exchange.
#[must_use]
pub fn build_file_key_response(
    random: &[u8; 32],
    point: &[u8; EC_POINT_LEN],
    transaction: u64,
) -> Vec<u8> {
    build_key_message(random, point, transaction, 4)
}

fn build_key_message(
    digest: &[u8; 32],
    point: &[u8; EC_POINT_LEN],
    sent_at: u64,
    key_index: u64,
) -> Vec<u8> {
    let mut key = pb::Encoder::new();
    key.varint(1, 1).bytes(2, point);
    let key = key.into_vec();

    let mut inner = pb::Encoder::new();
    inner
        .varint(1, 1)
        .bytes(2, digest)
        .varint(3, 32)
        .varint(4, 2)
        .bytes(5, &key);
    let inner = inner.into_vec();

    let mut level = pb::Encoder::new();
    level.bytes(1, &inner);
    let level = level.into_vec();

    let mut block = pb::Encoder::new();
    block.varint(1, 2).bytes(3, &level);
    let block = block.into_vec();

    let mut eight = pb::Encoder::new();
    eight.varint(1, 5).varint(2, 6).bytes(8, &block);
    let eight = eight.into_vec();

    let mut seven = pb::Encoder::new();
    seven.varint(1, key_index).bytes(2, &eight);
    let seven = seven.into_vec();

    let mut five = pb::Encoder::new();
    five.varint(1, 6).bytes(7, &seven);
    let five = five.into_vec();

    let mut body = pb::Encoder::new();
    body.varint(1, 1)
        .varint(2, 1)
        .varint(3, sent_at)
        .bytes(5, &five);
    let body = body.into_vec();

    let mut first = pb::Encoder::new();
    first.bytes(1, &body);
    let first = first.into_vec();

    let mut outer = pb::Encoder::new();
    outer.bytes(2, &first);
    let outer = outer.into_vec();

    let mut message = vec![KIND, VERSION];
    let total = 4 + outer.len();
    message.extend_from_slice(&u16::try_from(total).unwrap_or(u16::MAX).to_be_bytes());
    message.extend_from_slice(&outer);
    message
}

/// Builds the short acknowledgement the app sends first in reply to an offer.
///
/// Captured as `5 { 1: 5, 6 { 1: 10000, 2: 48, 5: "" } }` with the same three levels
/// of wrapping every announcement uses.
#[must_use]
pub fn build_offer_ack(sent_at: u64) -> Vec<u8> {
    let mut slot = pb::Encoder::new();
    slot.varint(1, 10_000).varint(2, 48).bytes(5, &[]);
    let slot = slot.into_vec();

    let mut five = pb::Encoder::new();
    five.varint(1, 5).bytes(6, &slot);
    let five = five.into_vec();

    wrap(sent_at, &five)
}

/// Builds the status message the app sends next.
///
/// Captured verbatim as a device that is not signed in:
/// `5 { 1: 6, 7 { 1: 8, 2 { 1: 6, 2: 1, 3 { 1: 203, 2: "device not logged in" } } } }`.
/// Saying so matters: the app reports its login state rather than hiding it, and a
/// client that pretends to be signed in when it is not would be lying to the phone.
#[must_use]
pub fn build_status_reply(sent_at: u64, logged_in: bool) -> Vec<u8> {
    build_status_message(sent_at, logged_in, 8)
}

/// Builds the signed-out response for a phone-initiated file offer on the native link.
#[must_use]
pub fn build_file_signed_out_response(transaction: u64) -> Vec<u8> {
    build_status_message(transaction, false, 4)
}

fn build_status_message(sent_at: u64, logged_in: bool, key_index: u64) -> Vec<u8> {
    let mut status = pb::Encoder::new();
    status.varint(1, if logged_in { 1 } else { 203 });
    let text = if logged_in {
        "logged in"
    } else {
        "device not logged in"
    };
    status.text(2, text);
    let status = status.into_vec();

    let mut inner = pb::Encoder::new();
    inner.varint(1, 6).varint(2, 1).bytes(3, &status);
    let inner = inner.into_vec();

    let mut seven = pb::Encoder::new();
    seven.varint(1, key_index).bytes(2, &inner);
    let seven = seven.into_vec();

    let mut five = pb::Encoder::new();
    five.varint(1, 6).bytes(7, &seven);
    let five = five.into_vec();

    wrap(sent_at, &five)
}

/// Builds the initiator's file-transfer service offer (category 5).
#[must_use]
pub fn build_service_offer(service_name: &str, transaction: u64) -> Vec<u8> {
    let mut service = pb::Encoder::new();
    service
        .varint(1, 15_000)
        .varint(2, 48)
        .varint(3, 35)
        .text(4, service_name);
    let service = service.into_vec();

    let mut five = pb::Encoder::new();
    five.varint(1, 5).bytes(6, &service);
    let five = five.into_vec();

    wrap_initiator(transaction, &five)
}

/// Builds the initiator's status query in the file-offer exchange.
#[must_use]
pub fn build_file_status_request(transaction: u64) -> Vec<u8> {
    let mut request = pb::Encoder::new();
    request.varint(1, 1);
    let request = request.into_vec();

    let mut auth = pb::Encoder::new();
    auth.varint(1, 6).varint(2, 4).bytes(6, &request);
    let auth = auth.into_vec();

    let mut seven = pb::Encoder::new();
    seven.varint(1, 4).bytes(2, &auth);
    let seven = seven.into_vec();

    let mut five = pb::Encoder::new();
    five.varint(1, 6).bytes(7, &seven);
    let five = five.into_vec();

    wrap_initiator(transaction, &five)
}

/// Builds the initiator's public-key message in the file-offer exchange.
#[must_use]
pub fn build_file_key_request(
    random: &[u8; 32],
    point: &[u8; EC_POINT_LEN],
    transaction: u64,
) -> Vec<u8> {
    let mut key = pb::Encoder::new();
    key.varint(1, 1).bytes(2, point);
    let key = key.into_vec();

    let mut inner = pb::Encoder::new();
    inner
        .varint(1, 1)
        .bytes(2, random)
        .varint(3, 32)
        .varint(4, 2)
        .bytes(5, &key);
    let inner = inner.into_vec();

    let mut level = pb::Encoder::new();
    level.bytes(1, &inner);
    let level = level.into_vec();

    let mut block = pb::Encoder::new();
    block.varint(1, 1).bytes(2, &level);
    let block = block.into_vec();

    let mut auth = pb::Encoder::new();
    auth.varint(1, 5).varint(2, 6).bytes(8, &block);
    let auth = auth.into_vec();

    let mut seven = pb::Encoder::new();
    seven.varint(1, 4).bytes(2, &auth);
    let seven = seven.into_vec();

    let mut five = pb::Encoder::new();
    five.varint(1, 6).bytes(7, &seven);
    let five = five.into_vec();

    wrap_initiator(transaction, &five)
}

/// Wraps a responder body in the three levels of announcement nesting.
fn wrap(sent_at: u64, five: &[u8]) -> Vec<u8> {
    encode_envelope(sent_at, five, false, true)
}

/// Wraps an initiator body in the three levels of announcement nesting.
fn wrap_initiator(sent_at: u64, five: &[u8]) -> Vec<u8> {
    encode_envelope(sent_at, five, false, false)
}

/// Wraps a responder's authenticated-encryption record in its kind-17 envelope.
#[must_use]
pub fn wrap_protected(transaction: u64, record: &[u8]) -> Vec<u8> {
    encode_envelope(transaction, record, true, true)
}

/// Wraps an initiator's authenticated-encryption record in its kind-17 envelope.
#[must_use]
pub fn wrap_protected_initiator(transaction: u64, record: &[u8]) -> Vec<u8> {
    encode_envelope(transaction, record, true, false)
}

fn encode_envelope(sent_at: u64, five: &[u8], protected: bool, responder: bool) -> Vec<u8> {
    let mut body = pb::Encoder::new();
    body.varint(1, 1);
    if responder {
        body.varint(2, 1);
    }
    body.varint(3, sent_at);
    if protected {
        body.varint(4, 1);
    }
    body.bytes(5, five);
    let body = body.into_vec();

    let mut first = pb::Encoder::new();
    first.bytes(1, &body);
    let first = first.into_vec();

    let mut outer = pb::Encoder::new();
    outer.bytes(2, &first);
    let outer = outer.into_vec();

    let mut message = vec![KIND, VERSION];
    let total = 4 + outer.len();
    message.extend_from_slice(&u16::try_from(total).unwrap_or(u16::MAX).to_be_bytes());
    message.extend_from_slice(&outer);
    message
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Builds the announcement the capture shows, field for field.
    ///
    /// Built rather than pasted so the length prefixes cannot drift away from the
    /// contents; the field numbers and values are the captured ones.
    fn build_clipboard() -> Vec<u8> {
        let mut key = pb::Encoder::new();
        key.bytes(1, &[0xbd, 0xa6, 0x56, 0x40, 0xc9, 0xbf, 0x1d, 0xb1]);
        key.bytes(2, &[0x60; 32]);

        let mut service = pb::Encoder::new();
        service
            .varint(1, 10_000)
            .varint(2, 16)
            .varint(3, 25)
            .text(4, "com.milink.service:universalClipboard")
            .bytes(5, key.as_slice())
            .bytes(6, &[0u8; 143]);
        let service = service.into_vec();

        let mut group = pb::Encoder::new();
        group.varint(1, 5).bytes(6, &service);
        let group = group.into_vec();

        let mut inner = pb::Encoder::new();
        inner
            .varint(1, 4)
            .varint(3, 1_795_181_361_560)
            .bytes(5, &group);
        let inner = inner.into_vec();

        let mut wrapper = pb::Encoder::new();
        wrapper.bytes(1, &inner);
        let wrapper = wrapper.into_vec();

        let mut outer = pb::Encoder::new();
        outer.bytes(2, &wrapper);
        let body = outer.into_vec();

        let mut bytes = vec![KIND, VERSION];
        let total = 4 + body.len();
        bytes.extend_from_slice(&u16::try_from(total).unwrap_or(u16::MAX).to_be_bytes());
        bytes.extend_from_slice(&body);
        bytes
    }

    #[test]
    fn a_service_name_parses_as_a_service() {
        let announcement = Announcement::parse(&build_clipboard()).expect("parses");
        let name = announcement.services[0]
            .service_name()
            .expect("service name");
        assert_eq!(name.service(), "universalClipboard");
        // The package is not one `AppId` names, so `to_wire` keeps only the
        // service half; the raw name is preserved on the service itself.
        assert_eq!(
            announcement.services[0].name,
            "com.milink.service:universalClipboard"
        );
    }

    /// Builds an announcement whose service payload holds `payload`.
    fn with_payload(payload: &[u8]) -> Vec<u8> {
        let mut service = pb::Encoder::new();
        service
            .varint(1, 10_000)
            .text(4, "com.milink.service:universalClipboard")
            .bytes(6, payload);
        let service = service.into_vec();
        let mut group = pb::Encoder::new();
        group.varint(1, 5).bytes(6, &service);
        let group = group.into_vec();
        let mut inner = pb::Encoder::new();
        inner.varint(1, 4).bytes(5, &group);
        let inner = inner.into_vec();
        let mut wrapper = pb::Encoder::new();
        wrapper.bytes(1, &inner);
        let wrapper = wrapper.into_vec();
        let mut outer = pb::Encoder::new();
        outer.bytes(2, &wrapper);
        let body = outer.into_vec();
        let mut message = vec![KIND, VERSION];
        let total = 4 + body.len();
        message.extend_from_slice(&u16::try_from(total).unwrap_or(u16::MAX).to_be_bytes());
        message.extend_from_slice(&body);
        message
    }

    #[test]
    fn a_device_key_is_found_where_the_phone_puts_it() {
        // The captured announcement embeds a 65-byte point inside a block whose
        // nesting is not decoded, so the key is located by shape.
        // A real coordinate looks random; an all-equal run is rejected on purpose.
        let mut point = vec![EC_UNCOMPRESSED];
        point.extend((0_u8..64).map(|index| index.wrapping_mul(37).wrapping_add(11)));
        let parsed = Announcement::parse(&with_payload(&point)).expect("parses");
        assert_eq!(parsed.device_key().map(|key| key.to_vec()), Some(point));
    }

    #[test]
    fn no_point_means_no_key_rather_than_a_wrong_one() {
        let parsed = Announcement::parse(&with_payload(&[0u8; 16])).expect("parses");
        assert!(parsed.device_key().is_none());
    }

    #[test]
    fn the_key_reply_has_the_shape_the_app_sends() {
        let mut point = [0_u8; EC_POINT_LEN];
        point[0] = EC_UNCOMPRESSED;
        for (index, byte) in point[1..].iter_mut().enumerate() {
            *byte = u8::try_from(index)
                .unwrap_or(0)
                .wrapping_mul(53)
                .wrapping_add(7);
        }
        let digest = [0x3C_u8; 32];
        let message = build_key_reply(&digest, &point, 2_118_816_309);

        // The peer must be able to find the key back with the same rule a captured
        // message satisfies.
        let parsed = Announcement::parse(&message).expect("parses");
        assert_eq!(
            parsed.device_key().map(|key| key.to_vec()),
            Some(point.to_vec())
        );
        assert_eq!(message[0], KIND);
        assert_eq!(message[1], VERSION);
        let declared = usize::from(u16::from_be_bytes([message[2], message[3]]));
        assert_eq!(declared, message.len(), "the header counts itself");
    }

    #[test]
    fn the_key_reply_is_close_in_size_to_the_captured_one() {
        let point = [0x04_u8; EC_POINT_LEN];
        // Same magnitude as the captured timestamp: a small one encodes in fewer
        // bytes and would make the comparison meaningless.
        let message = build_key_reply(&[0_u8; 32], &point, 2_118_816_309);
        // The captured reply was 154 bytes; ours must not be wildly different, or a
        // field is missing.
        let difference = message.len().abs_diff(154);
        assert!(difference <= 2, "got {} bytes", message.len());
    }

    #[test]
    fn the_offer_ack_matches_the_captured_size() {
        let message = build_offer_ack(2_118_816_309);
        assert_eq!(
            message.len(),
            31,
            "the captured acknowledgement is 31 bytes"
        );
        assert_eq!(message[0], KIND);
    }

    #[test]
    fn the_status_reply_says_what_it_means() {
        let signed_out = build_status_reply(2_118_816_309, false);
        assert_eq!(
            signed_out.len(),
            59,
            "the captured status message is 59 bytes"
        );
        let text = String::from_utf8_lossy(&signed_out);
        assert!(
            text.contains("device not logged in"),
            "the phone is told the truth about the login state"
        );
    }

    #[test]
    fn distinguishes_first_auth_request_from_protected_payload() {
        let transaction = 700_231_156;
        let mut request = pb::Encoder::new();
        request.varint(1, 1).bytes(2, &[0x42; 16]);
        let mut auth = pb::Encoder::new();
        auth.varint(1, 6).varint(2, 4).bytes(6, request.as_slice());
        let mut wrapper = pb::Encoder::new();
        wrapper.varint(1, 86).bytes(2, auth.as_slice());
        let mut group = pb::Encoder::new();
        group.varint(1, 6).bytes(7, wrapper.as_slice());
        let parsed = Announcement::parse(&wrap(transaction, group.as_slice())).unwrap();
        assert_eq!(parsed.sent_at, transaction);
        assert_eq!(parsed.file_auth_request, Some(FileAuthRequest::Status));

        let mut body = pb::Encoder::new();
        body.varint(1, 1)
            .varint(2, 1)
            .varint(3, transaction)
            .varint(4, 1)
            .bytes(5, &[0; 395]);
        let mut wrapper = pb::Encoder::new();
        wrapper.bytes(1, body.as_slice());
        let mut outer = pb::Encoder::new();
        outer.bytes(2, wrapper.as_slice());
        let mut protected = vec![KIND, VERSION, 1, 164];
        protected.extend(outer.into_vec());
        let parsed = Announcement::parse(&protected).unwrap();
        assert_eq!(parsed.sent_at, transaction);
        assert_eq!(parsed.protected_body.as_deref(), Some([0; 395].as_slice()));
        assert_eq!(parsed.file_auth_request, None);
    }

    #[test]
    fn native_responses_preserve_transaction_and_match_the_reference_sizes() {
        let transaction = 700_231_156;
        for (response, length) in [
            (build_offer_ack(transaction), 31),
            (build_file_signed_out_response(transaction), 59),
            (
                build_file_key_response(&[0; 32], &[EC_UNCOMPRESSED; EC_POINT_LEN], transaction),
                154,
            ),
        ] {
            assert_eq!(response.len(), length);
            let parsed = Announcement::parse(&response).unwrap();
            assert_eq!(parsed.sent_at, transaction);
            assert_eq!(parsed.file_auth_request, None);
        }
    }

    #[test]
    fn another_envelope_is_refused() {
        assert_eq!(
            Announcement::parse(&[9, 4, 0, 4]),
            Err(AnnouncementError::NotAnnouncement)
        );
        assert_eq!(
            Announcement::parse(&[]),
            Err(AnnouncementError::NotAnnouncement)
        );
    }

    #[test]
    fn initiator_and_responder_envelopes_distinguish_role_field() {
        let tx = 700_231_156;
        let offer = build_service_offer("com.miui.mishare.connectivity:miLyraShareTransfer", tx);
        let ack = build_offer_ack(tx);

        let extract_body = |msg: &[u8]| {
            let outer = pb::decode(&msg[4..]).unwrap();
            let first = pb::decode(pb::bytes(&outer, 2).unwrap()).unwrap();
            pb::decode(pb::bytes(&first, 1).unwrap()).unwrap()
        };

        let offer_body = extract_body(&offer);
        assert_eq!(pb::varint(&offer_body, 2), None);
        assert_eq!(pb::varint(&offer_body, 3), Some(tx));

        let ack_body = extract_body(&ack);
        assert_eq!(pb::varint(&ack_body, 2), Some(1));
        assert_eq!(pb::varint(&ack_body, 3), Some(tx));
    }

    #[test]
    fn a_message_without_services_is_empty_rather_than_wrong() {
        // The wrapper with a timestamp but no service group.
        let body = [0x12, 0x04, 0x0a, 0x02, 0x18, 0x01];
        let mut bytes = vec![KIND, VERSION, 0, u8::try_from(4 + body.len()).unwrap()];
        bytes.extend_from_slice(&body);
        let announcement = Announcement::parse(&bytes).expect("parses");
        assert_eq!(announcement.services.len(), 0);
        assert_eq!(announcement.names().len(), 0);
    }
}
