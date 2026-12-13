//! Publishing this Mac as a lyra peer.
//!
//! The responder owns one service instance, `<did>._lyra-mdns._udp.local`, and
//! answers three kinds of question:
//!
//! * `PTR _lyra-mdns._udp.local` — "does anyone publish this service type?"
//! * `SRV`/`TXT`/`ANY` for the instance — "where is it and what is its payload?"
//! * `A <did>.local` — "what address does it live at?"
//!
//! Addresses are taken from every non-loopback IPv4 interface, so a peer on
//! either of this Mac's two subnets can reach us.
//!
//! Known asymmetry, measured against the live vendor app: the vendor's
//! `lyra-mdns-core` responder does **not** answer `PTR _lyra-mdns._udp.local`,
//! `ANY` or `TXT` questions for its instance, with or without the
//! unicast-response bit, when they come from `:5353`. Its own browser side sends
//! questions from an ephemeral port with the unicast-response bit set, so it is
//! likely to answer only that shape. This responder answers either shape, which
//! is what a plain mDNS peer does; whether the phone accepts it is still to be
//! measured once the `appdata` payload is understood.

use std::io;
use std::net::{IpAddr, SocketAddr, UdpSocket};
use std::str::FromStr;
use std::time::{Duration, Instant};

use hickory_proto::op::{Message, MessageType};
use hickory_proto::rr::{Name, RData, Record, RecordType};
use mc_proto::did::DidShort;
use mc_proto::discovery::{ADVERTISED_PORT, SERVICE_TYPE, TxtRecord};

use crate::socket::{MDNS_PORT, MdnsSocket};
use crate::wire;

/// Largest mDNS datagram this responder will read.
const READ_BUFFER: usize = 9000;

/// How often the responder repeats its unsolicited announcement.
pub const ANNOUNCE_INTERVAL: Duration = Duration::from_secs(60);

/// A published lyra service.
#[derive(Debug)]
pub struct Responder {
    socket: MdnsSocket,
    did: DidShort,
    instance: Name,
    host: Name,
    addresses: Vec<std::net::Ipv4Addr>,
    txt: TxtRecord,
    refresh_addresses: bool,
    last_announce: Option<Instant>,
    buffer: Vec<u8>,
}

impl Responder {
    /// Publishes `did` with the given `appdata` payload.
    pub fn new(did: DidShort, txt: TxtRecord) -> io::Result<Self> {
        Self::with_timeout(did, txt, Duration::from_millis(500))
    }

    /// Publishes a device with a custom socket read timeout for shared event loops.
    pub fn with_timeout(did: DidShort, txt: TxtRecord, timeout: Duration) -> io::Result<Self> {
        let socket = MdnsSocket::bind_with_timeout(timeout)?;
        let addresses = crate::socket::local_ipv4();
        let mut responder = Self::with_socket(socket, did, txt, addresses)?;
        responder.refresh_addresses = true;
        Ok(responder)
    }

    /// Builds a responder on an existing socket. Split out so tests can avoid
    /// binding a real port.
    fn with_socket(
        socket: MdnsSocket,
        did: DidShort,
        txt: TxtRecord,
        addresses: Vec<std::net::Ipv4Addr>,
    ) -> io::Result<Self> {
        let instance = Name::from_str(&did.mdns_instance()).map_err(to_io)?;
        let host = Name::from_str(&did.mdns_hostname()).map_err(to_io)?;
        Ok(Self {
            socket,
            did,
            instance,
            host,
            addresses,
            txt,
            refresh_addresses: false,
            last_announce: None,
            buffer: vec![0; READ_BUFFER],
        })
    }

    /// The device id this responder publishes.
    #[must_use]
    pub fn did(&self) -> DidShort {
        self.did
    }

    /// Replaces the advertised metadata, for example when a service attaches.
    pub fn set_txt(&mut self, txt: TxtRecord) -> io::Result<()> {
        self.txt = txt;
        self.announce()
    }

    /// The records this responder is authoritative for.
    #[must_use]
    pub fn records(&self) -> Vec<hickory_proto::rr::Record> {
        let mut records = vec![
            wire::ptr_record(self.instance.clone(), wire::RECORD_TTL),
            wire::srv_record(
                self.instance.clone(),
                self.host.clone(),
                ADVERTISED_PORT,
                wire::RECORD_TTL,
            ),
            wire::txt_record(self.instance.clone(), &self.txt, wire::RECORD_TTL),
        ];
        for address in &self.addresses {
            records.push(wire::a_record(
                self.host.clone(),
                *address,
                wire::RECORD_TTL,
            ));
        }
        records
    }

    /// Sends an unsolicited announcement of every record.
    pub fn announce(&mut self) -> io::Result<()> {
        if self.refresh_addresses {
            let fresh = crate::socket::local_ipv4();
            if !fresh.is_empty() {
                self.addresses = fresh;
            }
        }
        self.last_announce = Some(Instant::now());
        self.multicast_records(wire::RECORD_TTL)
    }

    /// Sends TTL-zero records when the advertised listener shuts down.
    pub fn withdraw(&self) -> io::Result<()> {
        self.multicast_records(0)?;
        // On macOS closing immediately after the multicast goodbye can block
        // close(2) for a second. Let the stack dispatch the final datagrams.
        #[cfg(target_os = "macos")]
        std::thread::sleep(Duration::from_millis(10));
        Ok(())
    }

    fn multicast_records(&self, ttl: u32) -> io::Result<()> {
        let mut message = Message::response(0, hickory_proto::op::OpCode::Query);
        message.metadata.authoritative = true;
        let records = self.records();
        for mut record in records {
            record.ttl = ttl;
            message.add_answer(record);
        }
        self.socket.send_multicast(&encode(&message)?)?;
        Ok(())
    }

    /// Announces if the interval has elapsed.
    pub fn announce_if_due(&mut self) -> io::Result<bool> {
        let due = self
            .last_announce
            .is_none_or(|sent| sent.elapsed() >= ANNOUNCE_INTERVAL);
        if !due {
            return Ok(false);
        }
        self.announce()?;
        Ok(true)
    }

    /// Builds the response for a question message.
    ///
    /// Split from [`Responder::poll`] so the answer logic can be exercised
    /// without a socket.
    #[must_use]
    pub fn reply_for(&self, message: &Message) -> Message {
        let mut reply = Message::response(message.metadata.id, hickory_proto::op::OpCode::Query);
        reply.metadata.authoritative = true;

        let service = wire::normalise(&wire::service_name());
        let instance = wire::normalise(&self.instance);
        let host = wire::normalise(&self.host);

        for question in &message.queries {
            let name = wire::normalise(question.name());
            let wanted = question.query_type();
            let any = wanted == RecordType::ANY;

            if name == service && (any || wanted == RecordType::PTR) {
                for record in self.records() {
                    reply.add_answer(record);
                }
            } else if name == instance {
                for record in self.records() {
                    let record_type = record.record_type();
                    let serves = any
                        || record_type == wanted
                        // An SRV answer is only useful with the target address.
                        || (wanted == RecordType::SRV && record_type == RecordType::A);
                    if serves {
                        reply.add_answer(record);
                    }
                }
            } else if name == host && (any || wanted == RecordType::A) {
                for record in self.records() {
                    if record.record_type() == RecordType::A {
                        reply.add_answer(record);
                    }
                }
            }
        }
        reply
    }

    fn lyra_browse_reply(&self, from: SocketAddr) -> io::Result<Message> {
        let id = self.did.to_text();
        let instance = Name::from_str(&format!("{id}.{SERVICE_TYPE}.")).map_err(to_io)?;
        let host = Name::from_str(&format!("{id}.local.")).map_err(to_io)?;
        let mut reply = Message::response(0, hickory_proto::op::OpCode::Query);
        reply.metadata.authoritative = true;
        reply.add_answer(wire::ptr_record(instance.clone(), wire::RECORD_TTL));

        let mut txt = self.txt.clone();
        txt.capability_hash.get_or_insert(0);
        let addresses = route_addresses(from)?;
        if let Some((name, _)) = &addresses {
            txt.debug_info = Some(format!("{{msg:reply, ifname:{name}}}"));
        }
        let mut records = vec![
            wire::srv_record(
                instance.clone(),
                host.clone(),
                ADVERTISED_PORT,
                wire::RECORD_TTL,
            ),
            wire::txt_record(instance, &txt, wire::RECORD_TTL),
        ];
        if let Some((_, addresses)) = addresses {
            for address in addresses {
                records.push(match address {
                    IpAddr::V4(v4) => wire::a_record(host.clone(), v4, wire::RECORD_TTL),
                    IpAddr::V6(v6) => Record::from_rdata(
                        host.clone(),
                        wire::RECORD_TTL,
                        RData::AAAA(hickory_proto::rr::rdata::AAAA(v6)),
                    ),
                });
            }
        } else {
            records.extend(
                self.addresses
                    .iter()
                    .map(|ip| wire::a_record(host.clone(), *ip, wire::RECORD_TTL)),
            );
        }
        for mut record in records {
            record.mdns_cache_flush = true;
            reply.add_additional(record);
        }
        Ok(reply)
    }

    /// Reads one datagram and answers it if it is a question we can serve.
    ///
    /// Returns how many records were sent in reply.
    pub fn poll(&mut self) -> io::Result<usize> {
        let Some((length, from)) = self.socket.recv(&mut self.buffer)? else {
            return Ok(0);
        };
        let Ok(message) = Message::from_vec(&self.buffer[..length]) else {
            return Ok(0);
        };
        if message.metadata.message_type != MessageType::Query {
            return Ok(0);
        }

        // Xiaomi's ephemeral-port QU browser expects a zero-ID mDNS response
        // with a PTR answer and the target records in the additional section.
        if from.port() != MDNS_PORT && is_lyra_browse(&message) {
            let response = self.lyra_browse_reply(from)?;
            let sent = response.answers.len() + response.additionals.len();
            self.socket.send_to(&encode(&response)?, from)?;
            return Ok(sent);
        }

        let mut reply = self.reply_for(&message);
        if reply.answers.is_empty() {
            return Ok(0);
        }
        let sent = reply.answers.len();
        let legacy = from.port() != MDNS_PORT;
        if legacy {
            format_legacy_reply(&message, &mut reply);
        }
        let bytes = encode(&reply)?;
        if legacy
            || message
                .queries
                .iter()
                .all(hickory_proto::op::Query::mdns_unicast_response)
        {
            self.socket.send_to(&bytes, from)?;
        } else {
            self.socket.send_multicast(&bytes)?;
        }
        Ok(sent)
    }
}

fn is_lyra_browse(message: &Message) -> bool {
    message.metadata.id == 0
        && message.queries.len() == 1
        && message.queries[0].mdns_unicast_response()
        && message.queries[0].query_type() == RecordType::PTR
        && wire::normalise(message.queries[0].name()) == SERVICE_TYPE
}

fn route_addresses(peer: SocketAddr) -> io::Result<Option<(String, Vec<IpAddr>)>> {
    let route = UdpSocket::bind("0.0.0.0:0")?;
    route.connect(peer)?;
    let source = route.local_addr()?.ip();
    let adapters = if_addrs::get_if_addrs()?;
    let Some(adapter) = adapters.iter().find(|adapter| adapter.ip() == source) else {
        return Ok(None);
    };
    let mut addresses = vec![source];
    if let Some(v6) = adapters
        .iter()
        .find(|other| other.name == adapter.name && other.ip().is_ipv6())
    {
        addresses.push(v6.ip());
    }
    Ok(Some((adapter.name.clone(), addresses)))
}

/// Formats a unicast reply to an ephemeral-port DNS client (RFC 6762 § 6.7).
fn format_legacy_reply(query: &Message, reply: &mut Message) {
    reply.queries.clone_from(&query.queries);
    for record in &mut reply.answers {
        record.ttl = record.ttl.min(10);
        record.mdns_cache_flush = false;
    }
}

fn to_io(error: hickory_proto::ProtoError) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, error)
}

fn encode(message: &Message) -> io::Result<Vec<u8>> {
    message.to_vec().map_err(to_io)
}

#[cfg(test)]
mod tests {
    use super::*;
    use mc_proto::discovery::SERVICE_TYPE;

    fn sample_txt() -> TxtRecord {
        let mut record = TxtRecord::default();
        record.insert(
            mc_proto::discovery::TXT_KEY_APP_DATA,
            "AkEBGis8TaGyAAjZP7dsAwEDGgoDAYwXAQEgIwAjApS4AglYaWFvbWkgOTk=",
        );
        record.insert(mc_proto::discovery::TXT_KEY_MEDIUM_TYPE, "256");
        record
    }

    fn responder() -> Option<Responder> {
        let socket = MdnsSocket::bind_with_timeout(Duration::from_millis(50)).ok()?;
        let did = DidShort::parse("0F1E2D3C").unwrap();
        Responder::with_socket(
            socket,
            did,
            sample_txt(),
            vec![std::net::Ipv4Addr::new(192, 168, 1, 4)],
        )
        .ok()
    }

    #[test]
    fn publishes_the_expected_record_set() {
        let Some(responder) = responder() else { return };
        let records = responder.records();
        let types: Vec<RecordType> = records
            .iter()
            .map(hickory_proto::rr::Record::record_type)
            .collect();
        assert!(types.contains(&RecordType::PTR));
        assert!(types.contains(&RecordType::SRV));
        assert!(types.contains(&RecordType::TXT));
        assert!(types.contains(&RecordType::A));

        let names: Vec<String> = records.iter().map(|r| wire::normalise(&r.name)).collect();
        assert!(names.contains(&SERVICE_TYPE.to_owned()));
        assert!(names.contains(&"0f1e2d3c._lyra-mdns._udp.local".to_owned()));
        assert!(names.contains(&"0f1e2d3c.local".to_owned()));
    }

    #[test]
    fn answering_a_ptr_question_returns_the_whole_set() {
        let Some(responder) = responder() else { return };
        let query = wire::query(&wire::service_name(), RecordType::PTR);
        let reply = responder.reply_for(&query);
        assert_ne!(reply.answers.len(), 0);
        assert!(
            reply
                .answers
                .iter()
                .any(|r| r.record_type() == RecordType::PTR)
        );
    }

    #[test]
    fn a_legacy_reply_echoes_the_question_with_a_short_ttl() {
        let Some(responder) = responder() else { return };
        let mut instance = responder.instance.clone();
        instance.set_fqdn(true);
        let mut question = wire::query(&instance, RecordType::TXT);
        question.metadata.id = 1729;
        let mut reply = responder.reply_for(&question);
        format_legacy_reply(&question, &mut reply);

        let response = Message::from_vec(&encode(&reply).unwrap()).unwrap();
        assert_eq!(response.metadata.id, 1729);
        assert_eq!(response.queries, question.queries);
        assert_eq!(response.answers.len(), 1);
        assert_eq!(response.answers[0].ttl, 10);
        assert!(!response.answers[0].mdns_cache_flush);
    }

    #[test]
    fn a_lyra_qu_browse_reply_has_target_records_in_the_additional_section() {
        let Some(responder) = responder() else { return };
        let mut query = wire::query(&wire::service_name(), RecordType::PTR);
        query.metadata.id = 0;
        query.queries[0].set_mdns_unicast_response(true);
        let query = Message::from_vec(&encode(&query).unwrap()).unwrap();
        assert!(is_lyra_browse(&query));
        let reply = responder
            .lyra_browse_reply("127.0.0.1:35500".parse().unwrap())
            .unwrap();
        let reply = Message::from_vec(&encode(&reply).unwrap()).unwrap();
        assert_eq!(reply.metadata.id, 0);
        assert_eq!(reply.queries.len(), 0);
        assert_eq!(reply.answers.len(), 1);
        assert_eq!(reply.answers[0].record_type(), RecordType::PTR);
        assert_eq!(reply.answers[0].ttl, 120);
        assert!(!reply.answers[0].mdns_cache_flush);
        assert_eq!(reply.additionals[0].record_type(), RecordType::SRV);
        assert_eq!(reply.additionals[1].record_type(), RecordType::TXT);
        assert_eq!(reply.additionals[2].record_type(), RecordType::A);
        assert!(
            reply
                .additionals
                .iter()
                .all(|record| record.mdns_cache_flush && record.ttl == 120)
        );
    }

    #[test]
    fn unrelated_questions_get_no_answer() {
        let Some(responder) = responder() else { return };
        let name = Name::from_str("printer._ipp._tcp.local.").unwrap();
        let query = wire::query(&name, RecordType::PTR);
        let reply = responder.reply_for(&query);
        assert_eq!(reply.answers.len(), 0);
    }

    #[test]
    fn a_question_for_our_host_returns_only_addresses() {
        let Some(responder) = responder() else { return };
        let name = responder.host.clone();
        let query = wire::query(&name, RecordType::A);
        let reply = responder.reply_for(&query);
        assert_ne!(reply.answers.len(), 0);
        assert!(
            reply
                .answers
                .iter()
                .all(|r| r.record_type() == RecordType::A)
        );
    }
}
