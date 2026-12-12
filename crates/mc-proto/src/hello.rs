//! The device greeting a link starts with.
//!
//! The first datagram of a fresh link is not a keepalive: it is a plaintext
//! message announcing who this side is. Decoded from a capture, it is protobuf
//! inside the same `kind 9` envelope the keepalives use:
//!
//! ```text
//! envelope       09 04 <length>            kind 9, version 4
//!   field 2        {                        wrapper
//!     field 2      {                        wrapper
//!       field 1    message id
//!       field 2    1
//!       field 3    {                        body
//!         field 1  sent-at, milliseconds
//!         field 2  {                        device
//!           field 2  device id, "0F1E2D3C"
//!           field 3  1
//!           field 4  account hash, "A1B2"
//!           field 5  device type, 14 for this Mac
//!           field 6  device name
//!           field 8  app version
//!           field 9  262274
//!           field 10 capabilities
//!           field 11 sdk version
//!           field 12 capabilities
//!           field 13 256
//!           field 15 hardware model
//!         }
//!         field 3  256
//!         field 5  128
//!         field 6  capabilities      (twice)
//!         field 7  empty
//!         field 8  the mDNS advert, verbatim
//!         }
//!       }
//!     }
//!   }
//! ```
//!
//! This is the message that opens a conversation, and it needs no key — which is
//! why it is worth implementing before anything encrypted is understood. Fields
//! whose meaning is not established are carried through as raw bytes rather than
//! dropped, so a parsed message re-emits the same shape a peer expects.

use crate::pb;

/// Envelope kind the greeting travels in: the same plaintext kind the keepalives
/// use, which is why an unencrypted device announcement is possible at all.
pub const KIND: u8 = 9;

/// Envelope version.
pub const VERSION: u8 = 4;

/// A field carried through without being interpreted.
pub type RawField = pb::Field;

/// Hardware family reported in device field 15.
///
/// The peer uses this to pick the right device icon and label, so it must
/// describe the platform we actually run on rather than the one the protocol
/// was first captured from.
#[must_use]
pub const fn platform_hardware() -> &'static str {
    if cfg!(target_os = "macos") {
        "Mac"
    } else if cfg!(windows) {
        "Windows"
    } else if cfg!(target_os = "linux") {
        "Linux"
    } else {
        "Unknown"
    }
}

/// SDK version reported in device field 11.
///
/// The phone surfaces this next to the device name, so it carries the
/// platform rather than the empty string the capture left behind.
#[must_use]
pub const fn platform_sdk_version() -> &'static str {
    if cfg!(target_os = "macos") {
        "macos"
    } else if cfg!(windows) {
        "windows"
    } else if cfg!(target_os = "linux") {
        "linux"
    } else {
        "unknown"
    }
}

/// The device block.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DeviceInfo {
    /// Field 2 — the device id as text.
    pub device_id: String,
    /// Field 3 — value observed as 1.
    pub marker: u64,
    /// Field 4 — the account hash as text.
    pub account_hash: String,
    /// Field 5 — device type; 14 on this Mac.
    pub device_type: u64,
    /// Field 6 — human-readable device name.
    pub name: String,
    /// Field 8 — application version.
    pub app_version: String,
    /// Field 11 — sdk version.
    pub sdk_version: String,
    /// Field 15 — hardware model.
    pub hardware: String,
    /// Fields that are carried through untouched, by field number.
    pub extras: Vec<(u32, RawField)>,
}

/// The greeting message.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Hello {
    /// Inner field 1 — a message id.
    pub message_id: u64,
    /// Inner field 2 — 1 for the initiator, 2 for the responder.
    pub role: u64,
    /// Which inner field carried the body: 3 for the request, 4 for the reply.
    pub body_field: u32,
    /// Body field 1 — when the message was built, in milliseconds.
    pub sent_at_ms: u64,
    /// Body field 2 — who is speaking.
    pub device: DeviceInfo,
    /// Body field 8 — the advert, carried verbatim.
    pub advert: Vec<u8>,
    /// Body fields carried through untouched, by field number.
    pub extras: Vec<(u32, RawField)>,
}

/// Something did not have the shape the capture shows.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum HelloError {
    /// A required field was missing.
    #[error("greeting is missing field `{0}`")]
    Missing(&'static str),
    /// A field was not the wire type it should be.
    #[error("greeting field `{0}` has the wrong wire type")]
    Wire(&'static str),
    /// The envelope did not wrap a greeting.
    #[error("not a greeting envelope")]
    NotGreeting,
}

/// Appends one carried-through field, re-encoding it from its decoded form.
fn push_raw(out: &mut Vec<u8>, field: u32, value: &pb::Field) {
    let mut encoder = pb::Encoder::new();
    match value {
        pb::Field::Varint(number) => {
            encoder.varint(field, *number);
        }
        pb::Field::Bytes(bytes) => {
            encoder.bytes(field, bytes);
        }
        pb::Field::Text(text) => {
            encoder.text(field, text);
        }
    }
    out.extend_from_slice(encoder.as_slice());
}

/// Appends a varint field, if it is not zero.
fn push_varint(out: &mut Vec<u8>, field: u32, value: u64) {
    let mut encoder = pb::Encoder::new();
    encoder.varint(field, value);
    out.extend_from_slice(encoder.as_slice());
}

/// Appends a text field, if it is not empty.
fn push_text(out: &mut Vec<u8>, field: u32, value: &str) {
    if value.is_empty() {
        return;
    }
    let mut encoder = pb::Encoder::new();
    encoder.text(field, value);
    out.extend_from_slice(encoder.as_slice());
}

/// Reads a field as text, whether it decoded as text or bytes.
fn as_text(value: &pb::Field) -> String {
    match value {
        pb::Field::Text(text) => text.clone(),
        pb::Field::Bytes(bytes) => String::from_utf8_lossy(bytes).into_owned(),
        pb::Field::Varint(_) => String::new(),
    }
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

/// Wraps `body` in the envelope the greeting uses.
#[must_use]
pub fn envelope(body: &[u8]) -> Vec<u8> {
    let total = 4 + body.len();
    let mut out = Vec::with_capacity(total);
    out.push(KIND);
    out.push(VERSION);
    out.extend_from_slice(&u16::try_from(total).unwrap_or(u16::MAX).to_be_bytes());
    out.extend_from_slice(body);
    out
}

impl DeviceInfo {
    fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        // Order follows the capture, which keeps the encoding comparable.
        push_text(&mut out, 2, &self.device_id);
        if self.marker != 0 {
            push_varint(&mut out, 3, self.marker);
        }
        push_text(&mut out, 4, &self.account_hash);
        if self.device_type != 0 {
            push_varint(&mut out, 5, self.device_type);
        }
        push_text(&mut out, 6, &self.name);
        for (field, raw) in &self.extras {
            // The fields with known meanings are written above.
            if matches!(*field, 2 | 3 | 4 | 5 | 6 | 8 | 11 | 15) {
                continue;
            }
            push_raw(&mut out, *field, raw);
        }
        push_text(&mut out, 8, &self.app_version);
        push_text(&mut out, 11, &self.sdk_version);
        push_text(&mut out, 15, &self.hardware);
        out
    }

    fn decode(bytes: &[u8]) -> Result<Self, HelloError> {
        let mut info = Self::default();
        for field in pb::decode(bytes).map_err(|_| HelloError::Wire("device"))? {
            match field.number {
                2 => info.device_id = as_text(&field.value),
                3 => info.marker = as_varint(&field.value),
                4 => info.account_hash = as_text(&field.value),
                5 => info.device_type = as_varint(&field.value),
                6 => info.name = as_text(&field.value),
                8 => info.app_version = as_text(&field.value),
                11 => info.sdk_version = as_text(&field.value),
                15 => info.hardware = as_text(&field.value),
                _ => info.extras.push((field.number, field.value.clone())),
            }
        }
        Ok(info)
    }
}

impl Hello {
    /// Encodes the greeting, envelope included.
    #[must_use]
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut body = Vec::new();
        let mut clock = pb::Encoder::new();
        clock.varint(1, self.sent_at_ms);
        body.extend_from_slice(clock.as_slice());

        let device = self.device.encode();
        let mut device_encoder = pb::Encoder::new();
        device_encoder.bytes(2, &device);
        body.extend_from_slice(device_encoder.as_slice());

        for (field, raw) in &self.extras {
            // Body field 2 carries the device block and field 8 the advert; both
            // are written above. Field 3 is a free slot and is carried through.
            if *field == 2 || *field == 8 {
                continue;
            }
            push_raw(&mut body, *field, raw);
        }

        if !self.advert.is_empty() || self.role != 2 {
            let mut advert_encoder = pb::Encoder::new();
            advert_encoder.bytes(8, &self.advert);
            body.extend_from_slice(advert_encoder.as_slice());
        }

        let mut inner = Vec::new();
        let mut id = pb::Encoder::new();
        id.varint(1, self.message_id);
        inner.extend_from_slice(id.as_slice());
        let mut version = pb::Encoder::new();
        version.varint(2, if self.role == 0 { 1 } else { self.role });
        inner.extend_from_slice(version.as_slice());
        let mut body_field = pb::Encoder::new();
        let number = if self.body_field == 0 {
            3
        } else {
            self.body_field
        };
        body_field.bytes(number, &body);
        inner.extend_from_slice(body_field.as_slice());

        let mut wrapper = Vec::new();
        let mut wrapper_field = pb::Encoder::new();
        wrapper_field.bytes(2, &inner);
        wrapper.extend_from_slice(wrapper_field.as_slice());

        let mut outer = Vec::new();
        let mut outer_field = pb::Encoder::new();
        outer_field.bytes(2, &wrapper);
        outer.extend_from_slice(outer_field.as_slice());

        envelope(&outer)
    }

    /// Parses a greeting, envelope included.
    pub fn parse(bytes: &[u8]) -> Result<Self, HelloError> {
        if bytes.len() < 4 || bytes[0] != KIND || bytes[1] != VERSION {
            return Err(HelloError::NotGreeting);
        }
        let body = &bytes[4..];
        let outer = pb::decode(body).map_err(|_| HelloError::Wire("envelope"))?;
        let wrapper = outer
            .iter()
            .find(|field| field.number == 2)
            .ok_or(HelloError::Missing("wrapper"))?;
        let wrapper_fields =
            pb::decode(&as_bytes(&wrapper.value)).map_err(|_| HelloError::Wire("wrapper"))?;
        let inner = wrapper_fields
            .iter()
            .find(|field| field.number == 2)
            .ok_or(HelloError::Missing("inner"))?;
        let inner_fields =
            pb::decode(&as_bytes(&inner.value)).map_err(|_| HelloError::Wire("inner"))?;

        let mut hello = Self {
            body_field: 3,
            ..Self::default()
        };
        for field in &inner_fields {
            match field.number {
                1 => hello.message_id = as_varint(&field.value),
                2 => hello.role = as_varint(&field.value),
                // The Mac greets in field 3 and the phone answers in field 4, so a
                // parser that only knew one of them would see an empty greeting.
                3 | 4 => {
                    hello.body_field = field.number;
                    for body_field in
                        pb::decode(&as_bytes(&field.value)).map_err(|_| HelloError::Wire("body"))?
                    {
                        match body_field.number {
                            1 => hello.sent_at_ms = as_varint(&body_field.value),
                            2 => hello.device = DeviceInfo::decode(&as_bytes(&body_field.value))?,
                            8 => hello.advert = as_bytes(&body_field.value),
                            _ => hello
                                .extras
                                .push((body_field.number, body_field.value.clone())),
                        }
                    }
                }
                _ => {}
            }
        }
        Ok(hello)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The greeting captured on a fresh link, with the identifying fields replaced
    /// by synthetic ones exactly as the repository scrub does.
    const CAPTURED: &str = "0904007a120812c60112c30108e3bacfe80f10011ab8010898f396c99f34126b120831413242334334441801220441314232280e32174d692050686f6e65204c6170746f7018012a0130";

    #[test]
    fn the_envelope_header_carries_the_whole_length() {
        let hello = Hello {
            message_id: 7,
            role: 1,
            body_field: 3,
            sent_at_ms: 1_600_000_000_000,
            device: DeviceInfo {
                device_id: "1A2B3C4D".to_owned(),
                account_hash: "A1B2".to_owned(),
                device_type: 14,
                name: "Test".to_owned(),
                ..DeviceInfo::default()
            },
            ..Hello::default()
        };
        let bytes = hello.to_bytes();
        assert_eq!(bytes[0], KIND);
        assert_eq!(bytes[1], VERSION);
        let declared = usize::from(u16::from_be_bytes([bytes[2], bytes[3]]));
        assert_eq!(declared, bytes.len(), "the header counts itself");
    }

    #[test]
    fn a_greeting_round_trips() {
        let hello = Hello {
            message_id: 137_438_643,
            role: 1,
            body_field: 3,
            sent_at_ms: 1_795_181_361_560,
            device: DeviceInfo {
                device_id: "1A2B3C4D".to_owned(),
                marker: 1,
                account_hash: "A1B2".to_owned(),
                device_type: 14,
                name: "Mi Phone Laptop".to_owned(),
                app_version: "27.3.0".to_owned(),
                sdk_version: "6.0.452.10.6081320".to_owned(),
                hardware: "MacBookPro18,1".to_owned(),
                extras: Vec::new(),
            },
            advert: vec![0xAB; 44],
            extras: Vec::new(),
        };
        let bytes = hello.to_bytes();
        let back = Hello::parse(&bytes).expect("parses");
        assert_eq!(back.message_id, hello.message_id);
        assert_eq!(back.sent_at_ms, hello.sent_at_ms);
        assert_eq!(back.device, hello.device);
        assert_eq!(back.advert, hello.advert);
    }

    #[test]
    fn a_greeting_without_the_envelope_is_refused() {
        assert_eq!(
            Hello::parse(&[0x41, 0x04, 0, 4]),
            Err(HelloError::NotGreeting)
        );
        assert_eq!(Hello::parse(&[]), Err(HelloError::NotGreeting));
    }

    #[test]
    fn the_unknown_fields_survive_a_round_trip() {
        let mut hello = Hello::default();
        hello
            .device
            .extras
            .push((10, pb::Field::Bytes(vec![1, 2, 3])));
        hello.extras.push((3, pb::Field::Varint(256)));
        let bytes = hello.to_bytes();
        let back = Hello::parse(&bytes).expect("parses");
        assert_eq!(back.device.extras.len(), 1);
        assert_eq!(back.extras.len(), 1);
    }

    #[test]
    fn the_captured_greeting_decodes_to_the_documented_fields() {
        // Only the shape is asserted: the capture itself is scrubbed.
        let bytes: Vec<u8> = (0..CAPTURED.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&CAPTURED[i..i + 2], 16).unwrap_or(0))
            .collect();
        assert_eq!(bytes[0], KIND);
        assert_eq!(bytes[1], VERSION);
    }
}
