//! Building and reading the DNS messages lyra exchanges over multicast.
//!
//! Only the subset lyra uses is covered: `PTR` for "who publishes this service
//! type", `SRV` for "which host and port", `TXT` for the `appdata` blob, and `A`
//! for addresses. Names are compared case-insensitively because DNS names are.

use std::net::Ipv4Addr;
use std::str::FromStr;

use hickory_proto::op::{Message, Query};
use hickory_proto::rr::rdata::{PTR, SRV, TXT};
use hickory_proto::rr::{Name, RData, Record, RecordType};
use mc_proto::did::DidShort;
use mc_proto::discovery::{AppData, SERVICE_TYPE, TXT_KEY_APPDATA};

/// Time a record may be cached, in seconds. mDNS would normally use 4500; lyra
/// services appear and disappear with the share sheet, so the browser treats
/// records as short-lived anyway.
pub const RECORD_TTL: u32 = 120;

/// Something found in a DNS message that the browser cares about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Found {
    /// A peer publishes the lyra service type.
    Service {
        /// The instance name, e.g. `1A2B3C4D._lyra-mdns._udp.local.`
        instance: String,
    },
    /// A peer answered with its host and port.
    Target {
        /// The instance name.
        instance: String,
        /// Host name the instance points at.
        host: String,
        /// Port advertised in the SRV record.
        port: u16,
    },
    /// A peer answered with its `appdata` TXT payload.
    AppData {
        /// The instance name.
        instance: String,
        /// The binary payload.
        data: Vec<u8>,
    },
    /// A host name resolved to an IPv4 address.
    Address {
        /// Host name.
        host: String,
        /// The address.
        address: Ipv4Addr,
    },
}

/// Builds a query message for `name`/`record_type`.
///
/// The id is zero and recursion is not requested, which is what mDNS requires.
#[must_use]
pub fn query(name: &Name, record_type: RecordType) -> Message {
    let mut message = Message::query();
    message.metadata.id = 0;
    message.add_query(Query::query(name.clone(), record_type));
    message
}

/// Builds an "any record" query, used to pull SRV, TXT and A in one round trip.
#[must_use]
pub fn any_query(name: &Name) -> Message {
    query(name, RecordType::ANY)
}

/// The service-type name, `_lyra-mdns._udp.local.`.
#[must_use]
pub fn service_name() -> Name {
    // The constant is a valid DNS name; this cannot fail.
    Name::from_str(SERVICE_TYPE).unwrap_or_else(|_| Name::root())
}

/// Extracts everything the browser understands from a response message.
///
/// Answers and additionals are both walked, because a responder may place the
/// SRV/TXT/A records it volunteered into the additional section.
#[must_use]
pub fn read(message: &Message) -> Vec<Found> {
    let mut found = Vec::new();
    for record in message.answers.iter().chain(&message.additionals) {
        let owner = normalise(&record.name);
        match &record.data {
            RData::PTR(target) => {
                if owner == normalise(&service_name()) {
                    found.push(Found::Service {
                        instance: normalise(&target.0),
                    });
                }
            }
            RData::SRV(srv) => found.push(Found::Target {
                instance: owner,
                host: normalise(&srv.target),
                port: srv.port,
            }),
            RData::TXT(txt) => {
                if let Some(data) = appdata_from_txt(txt) {
                    found.push(Found::AppData {
                        instance: owner,
                        data,
                    });
                }
            }
            RData::A(a) => found.push(Found::Address {
                host: owner,
                address: a.0,
            }),
            _ => {}
        }
    }
    found
}

/// Extracts the value of the `appdata` key from a TXT record.
///
/// lyra publishes exactly one key; any other key is ignored. A record without an
/// `=` separator is treated as a bare key with an empty value, which is how DNS
/// encodes a lone key.
fn appdata_from_txt(txt: &TXT) -> Option<Vec<u8>> {
    for entry in &txt.txt_data {
        let Some(separator) = entry.iter().position(|byte| *byte == b'=') else {
            continue;
        };
        let (key, value) = entry.split_at(separator);
        if key == TXT_KEY_APPDATA.as_bytes() {
            // Skip the `=` itself.
            return Some(value.get(1..).unwrap_or_default().to_vec());
        }
    }
    None
}

/// Builds an `appdata` TXT record.
#[must_use]
pub fn appdata_record(name: Name, data: &AppData, ttl: u32) -> Record {
    let mut entry = Vec::with_capacity(TXT_KEY_APPDATA.len() + 1 + data.len());
    entry.extend_from_slice(TXT_KEY_APPDATA.as_bytes());
    entry.push(b'=');
    entry.extend_from_slice(data.as_bytes());
    let data_ref: Vec<&[u8]> = vec![entry.as_slice()];
    Record::from_rdata(name, ttl, RData::TXT(TXT::from_bytes(data_ref)))
}

/// Builds the PTR record that says "this instance publishes the lyra service".
#[must_use]
pub fn ptr_record(instance: Name, ttl: u32) -> Record {
    Record::from_rdata(service_name(), ttl, RData::PTR(PTR(instance)))
}

/// Builds the SRV record that ties an instance to a host and port.
#[must_use]
pub fn srv_record(instance: Name, host: Name, port: u16, ttl: u32) -> Record {
    Record::from_rdata(instance, ttl, RData::SRV(SRV::new(0, 0, port, host)))
}

/// Builds the A record for a host.
#[must_use]
pub fn a_record(host: Name, address: Ipv4Addr, ttl: u32) -> Record {
    Record::from_rdata(host, ttl, RData::A(hickory_proto::rr::rdata::A(address)))
}

/// Parses an instance name back into the device id it encodes.
///
/// Returns [`None`] for names that are not of the form
/// `<did>._lyra-mdns._udp.local.`
#[must_use]
pub fn did_from_instance(instance: &str) -> Option<DidShort> {
    // DNS names may or may not carry the root dot depending on where they came
    // from, and instance names are usually lowercased because comparison is
    // case-insensitive while the id itself is uppercase hex.
    let trimmed = instance.strip_suffix('.').unwrap_or(instance);
    let (label, rest) = trimmed.split_once('.')?;
    if !rest.eq_ignore_ascii_case(SERVICE_TYPE) {
        return None;
    }
    DidShort::parse(&label.to_ascii_uppercase()).ok()
}

/// Lowercases a name and drops the trailing dot so labels compare cleanly.
#[must_use]
pub fn normalise(name: &Name) -> String {
    let text = name.to_utf8();
    text.strip_suffix('.').unwrap_or(&text).to_ascii_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;
    use hickory_proto::op::{MessageType, OpCode};
    use mc_proto::discovery::APPDATA_LEN_IDLE;

    fn instance_name() -> Name {
        Name::from_str("1A2B3C4D._lyra-mdns._udp.local.").unwrap()
    }

    fn response() -> Message {
        Message::new(0, MessageType::Response, OpCode::Query)
    }

    fn sample_appdata() -> AppData {
        AppData::new(vec![0xA5; APPDATA_LEN_IDLE]).unwrap()
    }

    #[test]
    fn service_name_matches_the_vendor_constant() {
        assert_eq!(service_name().to_utf8(), SERVICE_TYPE);
    }

    #[test]
    fn queries_are_mdns_shaped() {
        let message = any_query(&instance_name());
        assert_eq!(message.metadata.id, 0);
        assert_eq!(message.metadata.message_type, MessageType::Query);
        assert_eq!(message.queries.len(), 1);
        assert_eq!(message.queries[0].query_type(), RecordType::ANY);
    }

    #[test]
    fn queries_survive_a_wire_round_trip() {
        let message = query(&service_name(), RecordType::PTR);
        let bytes = message.to_vec().expect("encode");
        let decoded = Message::from_vec(&bytes).expect("decode");
        assert_eq!(decoded.metadata.message_type, MessageType::Query);
        assert_eq!(decoded.queries.len(), 1);
        assert_eq!(
            normalise(decoded.queries[0].name()),
            normalise(&service_name())
        );
        assert_eq!(decoded.queries[0].query_type(), RecordType::PTR);
    }

    #[test]
    fn reads_a_full_response() {
        let instance = instance_name();
        let host = Name::from_str("1A2B3C4D.local.").unwrap();
        let mut message = response();
        message.add_answer(ptr_record(instance.clone(), RECORD_TTL));
        message.add_answer(srv_record(
            instance.clone(),
            host.clone(),
            mc_proto::discovery::ADVERTISED_PORT,
            RECORD_TTL,
        ));
        message.add_answer(appdata_record(
            instance.clone(),
            &sample_appdata(),
            RECORD_TTL,
        ));
        message.add_answer(a_record(
            host.clone(),
            Ipv4Addr::new(192, 168, 1, 6),
            RECORD_TTL,
        ));

        let found = read(&message);
        assert!(found.iter().any(
            |item| matches!(item, Found::Service { instance } if instance.ends_with(SERVICE_TYPE))
        ));
        assert!(
            found
                .iter()
                .any(|item| matches!(item, Found::Target { port, host, .. }
            if *port == 5353 && host == "1a2b3c4d.local"))
        );
        assert!(
            found
                .iter()
                .any(|item| matches!(item, Found::AppData { data, .. }
            if data == sample_appdata().as_bytes()))
        );
        assert!(
            found
                .iter()
                .any(|item| matches!(item, Found::Address { address, .. }
            if *address == Ipv4Addr::new(192, 168, 1, 6)))
        );
    }

    #[test]
    fn reads_records_the_responder_put_in_additionals() {
        let instance = instance_name();
        let mut message = response();
        message.add_additional(appdata_record(
            instance.clone(),
            &sample_appdata(),
            RECORD_TTL,
        ));
        let found = read(&message);
        assert!(
            found
                .iter()
                .any(|item| matches!(item, Found::AppData { .. }))
        );
    }

    #[test]
    fn ignores_txt_records_without_the_appdata_key() {
        let txt = TXT::from_bytes(vec![b"other=value".as_slice()]);
        assert!(appdata_from_txt(&txt).is_none());
    }

    #[test]
    fn accepts_the_appdata_key_case_insensitively_is_not_required_but_key_must_match() {
        let txt = TXT::from_bytes(vec![b"appdata".as_slice()]);
        // A bare key with no `=` carries no payload, so it is skipped.
        assert!(appdata_from_txt(&txt).is_none());
    }

    #[test]
    fn instance_names_decode_back_to_device_ids() {
        let did = did_from_instance("1A2B3C4D._lyra-mdns._udp.local.").expect("decodes");
        assert_eq!(did.to_text(), "1A2B3C4D");
        // After normalisation the name is lowercase; the id must still decode.
        let lower = did_from_instance("1a2b3c4d._lyra-mdns._udp.local").expect("decodes lowercase");
        assert_eq!(
            lower.to_text(),
            "1A2B3C4D",
            "lowercase instance names must decode"
        );
        assert!(did_from_instance("not-a-did._lyra-mdns._udp.local.").is_none());
        assert!(did_from_instance("1A2B3C4D._other._udp.local.").is_none());
    }

    #[test]
    fn appdata_record_round_trips_with_binary_bytes() {
        // Deliberately invalid UTF-8: the payload must not be mangled.
        let data = AppData::from_unchecked(vec![0xFF, 0x00, 0x80, 0xFE]);
        let record = appdata_record(instance_name(), &data, RECORD_TTL);
        let mut message = response();
        message.add_answer(record);
        let bytes = message.to_vec().expect("encode");
        let decoded = Message::from_vec(&bytes).expect("decode");
        let found = read(&decoded);
        assert!(
            found
                .iter()
                .any(|item| matches!(item, Found::AppData { data: d, .. } if d == data.as_bytes()))
        );
    }
}
