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

/// A parsed announcement message.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Announcement {
    /// The message category, field 1 of the wrapper.
    pub category: u64,
    /// The timestamp the wrapper carries.
    pub sent_at: u64,
    /// Field 1 of the inner wrapper.
    pub sequence: u64,
    /// Services carried by this message.
    pub services: Vec<Service>,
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
        let mut announcement = Self::default();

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
            for inner in &body {
                match inner.number {
                    1 => announcement.sequence = as_varint(&inner.value),
                    3 => announcement.sent_at = as_varint(&inner.value),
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
