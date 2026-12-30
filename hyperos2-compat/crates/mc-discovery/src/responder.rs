//! Publishing this Mac as a lyra peer.
//!
//! The responder owns one service instance, `<did>._lyra-mdns._udp.local`, and
//! answers three kinds of question:
//!
//! * `PTR _lyra-mdns._udp.local` — "does anyone publish this service type?"
//! * `SRV`/`TXT`/`ANY` for the instance — "where is it and what is its payload?"
//! * `A <did>.local` — "what address does it live at?"
//!
//! Multicast announcements enumerate LAN interfaces. A directed reply uses
//! the local address the OS selected for that peer so a phone does not dial
//! a different network on a multi-homed computer.

use std::collections::HashSet;
use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::str::FromStr;
use std::time::{Duration, Instant, SystemTime};

use hickory_proto::op::{Message, MessageType};
use hickory_proto::rr::{Name, RData, RecordType};
use mc_proto::did::DidShort;
use mc_proto::discovery::{ADVERTISED_PORT, SERVICE_TYPE, TxtRecord};

use crate::socket::{MDNS_PORT, MdnsSocket};
use crate::wire;

/// Largest mDNS datagram this responder will read.
const READ_BUFFER: usize = 9000;

/// How often the responder repeats its unsolicited announcement.
pub const ANNOUNCE_INTERVAL: Duration = Duration::from_secs(60);

/// Controls which LAN peers can discover this responder over mDNS.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Visibility {
    /// Multicast announcements and answer all LAN queries.
    #[default]
    Everyone,
    /// Suppress multicast announcements, passively learn same-account peer IPs
    /// whose mDNS `AppData` carries `account_hash` (plus explicitly allowed IPs),
    /// and answer queries **unicast only** for those IPs.
    SameAccountOnly {
        /// Expected two-byte account hash (`None` when not signed in).
        account_hash: Option<[u8; 2]>,
    },
}

/// Maximum number of packets drained in one [`Responder::poll`] call.
const MAX_PASSIVE_DRAIN: usize = 8;

/// Per-poll diagnostics without peer identifiers or query contents.
#[derive(Default, Debug)]
pub struct PollReport {
    /// At least one Lyra browse was suppressed by the visibility policy.
    pub filtered_browse: bool,
    /// Records successfully sent in reply to a query, excluding announcements.
    pub sent_records: usize,
    /// The source was already on our peer list. This is a routing hint, not authentication.
    pub known_source: bool,
    /// True for a directed reply, false for multicast or an idle poll.
    pub directed: bool,
    /// Routing properties of the answered question. Contains no addresses.
    pub query: QueryDetails,
}

/// Distinguishes a browse from a follow-up lookup without storing query names.
#[derive(Debug, Default)]
pub struct QueryDetails {
    /// The query requested the list of Lyra instances rather than resolving one.
    pub browse: bool,
    /// Source port differed from the shared mDNS port.
    pub ephemeral: bool,
    /// All questions requested unicast responses (QU).
    pub unicast_requested: bool,
}

/// A published lyra service.
#[derive(Debug)]
pub struct Responder {
    socket: MdnsSocket,
    did: DidShort,
    instance: Name,
    host: Name,
    addresses: Vec<std::net::Ipv4Addr>,
    txt: TxtRecord,
    visibility: Visibility,
    allowed_ips: HashSet<IpAddr>,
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
            visibility: Visibility::Everyone,
            allowed_ips: HashSet::new(),
            refresh_addresses: false,
            last_announce: None,
            buffer: vec![0; READ_BUFFER],
        })
    }

    /// Configures whether mDNS announcements and replies go to everyone on the
    /// LAN or strictly unicast to verified same-account peer IPs.
    pub fn set_visibility(&mut self, visibility: Visibility) {
        self.visibility = visibility;
    }

    /// Adds a peer IP to the discovery allowlist. This never authenticates a service.
    ///
    /// In [`Visibility::SameAccountOnly`] mode, newly added IPs also receive an
    /// immediate directed unicast mDNS announcement so the phone discovers this
    /// computer without waiting for the next query.
    pub fn allow_peer_ip(&mut self, ip: IpAddr) {
        if self.is_local_source(ip) || !self.allowed_ips.insert(ip) {
            return;
        }
        if matches!(self.visibility, Visibility::SameAccountOnly { .. }) {
            let _ = self.reannounce_peer_ip(ip);
        }
    }

    /// Refreshes a previously allowed peer's discovery record after account
    /// authentication. Does not add an address or change discovery visibility.
    /// Returns false when no directed announcement is permitted.
    pub fn reannounce_peer_ip(&self, ip: IpAddr) -> io::Result<bool> {
        self.refresh_known_peer(SocketAddr::new(ip, MDNS_PORT))
    }

    fn refresh_known_peer(&self, peer: SocketAddr) -> io::Result<bool> {
        // Public visibility enables multicast in addition to the directed
        // refresh sent when a known phone completes its account connection.
        if !self.allowed_ips.contains(&peer.ip()) || self.is_local_source(peer.ip()) {
            return Ok(false);
        }
        self.unicast_records_to(peer, wire::RECORD_TTL)?;
        Ok(true)
    }

    fn is_local_source(&self, ip: IpAddr) -> bool {
        matches!(ip, IpAddr::V4(v4) if self.addresses.contains(&v4) || self.socket.interfaces().contains(&v4))
    }

    /// Returns whether `ip` is permitted to receive a query reply under the
    /// current [`Visibility`] policy.
    #[must_use]
    pub fn allows_query_from(&self, ip: IpAddr) -> bool {
        match self.visibility {
            Visibility::Everyone => true,
            Visibility::SameAccountOnly { .. } => self.allowed_ips.contains(&ip),
        }
    }

    /// The device id this responder publishes.
    #[must_use]
    pub fn did(&self) -> DidShort {
        self.did
    }

    fn current_txt(&self) -> TxtRecord {
        let mut txt = self.txt.clone();
        if txt.timestamp_ms.is_some()
            && let Ok(elapsed) = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH)
        {
            txt.timestamp_ms = u64::try_from(elapsed.as_millis()).ok();
        }
        txt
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
            wire::txt_record(self.instance.clone(), &self.current_txt(), wire::RECORD_TTL),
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
        match self.visibility {
            Visibility::Everyone => self.multicast_records(wire::RECORD_TTL),
            Visibility::SameAccountOnly { .. } => self.unicast_records_to_allowed(wire::RECORD_TTL),
        }
    }

    /// Sends TTL-zero records and retires the advertised listener.
    pub fn withdraw(self) -> io::Result<()> {
        let result = match self.visibility {
            Visibility::Everyone => self.multicast_records(0),
            Visibility::SameAccountOnly { .. } => self.unicast_records_to_allowed(0),
        };
        // macOS can block close(2) for a second after multicast. Only the
        // socket outlives shutdown, never the responder loop or its callbacks.
        #[cfg(target_os = "macos")]
        std::thread::Builder::new()
            .name("mdns-close".into())
            .spawn(move || drop(self.socket))?;
        result
    }

    fn announcement(&self, ttl: u32) -> Message {
        let mut message = Message::response(0, hickory_proto::op::OpCode::Query);
        message.metadata.authoritative = true;
        let records = self.records();
        for mut record in records {
            record.ttl = ttl;
            message.add_answer(record);
        }
        message
    }

    fn multicast_records(&self, ttl: u32) -> io::Result<()> {
        let message = self.announcement(ttl);
        if self.addresses.is_empty() {
            return self.socket.send_multicast(&encode(&message)?).map(|_| ());
        }
        // A phone on Wi-Fi must never cache an Ethernet or VPN address.
        // If one adapter went away, still announce on the remaining links.
        let mut result = Err(io::Error::other("no active mDNS interface"));
        for &iface in &self.addresses {
            let mut per_link = message.clone();
            scope_addresses(&mut per_link, iface);
            let sent = self.socket.send_multicast_on(iface, &encode(&per_link)?);
            if result.is_err() {
                result = sent.map(|_| ());
            }
        }
        result
    }

    fn unicast_records_to(&self, peer: SocketAddr, ttl: u32) -> io::Result<()> {
        if !matches!(peer.ip(), IpAddr::V4(v4) if !v4.is_multicast() && !v4.is_unspecified() && !v4.is_broadcast())
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "expected a unicast IPv4 peer",
            ));
        }
        let message = self.lyra_browse_reply(peer, ttl)?;
        self.socket.send_to(&encode(&message)?, peer)?;
        Ok(())
    }

    fn unicast_records_to_allowed(&self, ttl: u32) -> io::Result<()> {
        let mut result = Ok(());
        for &ip in &self.allowed_ips {
            if self.is_local_source(ip) {
                continue;
            }
            if let Err(error) = self.unicast_records_to(SocketAddr::new(ip, MDNS_PORT), ttl) {
                result = Err(error);
            }
        }
        result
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

    fn lyra_browse_reply(&self, from: SocketAddr, ttl: u32) -> io::Result<Message> {
        let id = self.did.to_text();
        let instance = Name::from_str(&format!("{id}.{SERVICE_TYPE}.")).map_err(to_io)?;
        let host = Name::from_str(&format!("{id}.local.")).map_err(to_io)?;
        let mut reply = Message::response(0, hickory_proto::op::OpCode::Query);
        reply.metadata.authoritative = true;
        reply.add_answer(wire::ptr_record(instance.clone(), ttl));

        let mut txt = self.current_txt();
        txt.capability_hash.get_or_insert(0);
        let source = route_source(from)?;
        // Enumeration is optional. The selected source address is sufficient
        // even if an adapter disappears or Windows cannot list its metadata.
        if let Ok(adapters) = if_addrs::get_if_addrs()
            && let Some(adapter) = adapters.iter().find(|a| a.ip() == IpAddr::V4(source))
        {
            txt.debug_info = Some(format!("{{msg:reply, ifname:{}}}", adapter.name));
        }
        // The KCP receiver is IPv4-only. A link-local AAAA record can point
        // clients at a socket that does not exist, even on the correct NIC.
        for mut record in [
            wire::srv_record(instance.clone(), host.clone(), ADVERTISED_PORT, ttl),
            wire::txt_record(instance, &txt, ttl),
            wire::a_record(host, source, ttl),
        ] {
            record.mdns_cache_flush = true;
            reply.add_additional(record);
        }
        Ok(reply)
    }

    /// Reads one datagram (draining passive same-account responses first) and
    /// answers it if it is a question we can serve under the current [`Visibility`].
    ///
    /// Returns how many records were sent in reply.
    pub fn poll(&mut self) -> io::Result<usize> {
        Ok(self.poll_with_report()?.sent_records)
    }

    /// Reports filtered browse requests separately from successful replies.
    pub fn poll_with_report(&mut self) -> io::Result<PollReport> {
        let mut report = PollReport::default();
        for _ in 0..MAX_PASSIVE_DRAIN {
            let Some((length, from)) = self.socket.recv(&mut self.buffer)? else {
                return Ok(report);
            };
            // Our browser issues both QM and QU on the same machine. Loopback
            // is enabled on the shared sockets, so these are not phone probes.
            if self.is_local_source(from.ip()) {
                continue;
            }
            let Ok(message) = Message::from_vec(&self.buffer[..length]) else {
                continue;
            };
            if message.metadata.message_type == MessageType::Response {
                if let Visibility::SameAccountOnly {
                    account_hash: Some(expected_hash),
                } = self.visibility
                {
                    let learned =
                        matching_same_account_ips(&message, from.ip(), self.did, expected_hash);
                    for ip in learned {
                        self.allow_peer_ip(ip);
                    }
                }
                continue;
            }
            let Some((mut reply, directed)) = self.query_reply(&message, from)? else {
                report.filtered_browse |= self.filtered_browse(&message, from);
                // A busy LAN can deliver many unrelated queries between two
                // Lyra requests. Keep draining within the per-poll bound.
                continue;
            };
            if directed {
                self.socket.send_to(&encode(&reply)?, from)?;
            } else {
                // QM replies belong on the querier's link only.
                let iface = route_source(from)?;
                if !self.addresses.is_empty() && !self.addresses.contains(&iface) {
                    continue;
                }
                scope_addresses(&mut reply, iface);
                self.socket.send_multicast_on(iface, &encode(&reply)?)?;
            }
            report.known_source = self.allowed_ips.contains(&from.ip());
            report.directed = directed;
            report.query.browse = is_lyra_browse(&message);
            report.query.ephemeral = from.port() != MDNS_PORT;
            report.query.unicast_requested = requests_unicast(&message);
            report.sent_records = reply.answers.len() + reply.additionals.len();
            return Ok(report);
        }
        Ok(report)
    }

    fn filtered_browse(&self, message: &Message, from: SocketAddr) -> bool {
        message.metadata.message_type == MessageType::Query
            && is_lyra_browse(message)
            && !self.allows_query_from(from.ip())
    }

    fn query_reply(
        &self,
        message: &Message,
        from: SocketAddr,
    ) -> io::Result<Option<(Message, bool)>> {
        if message.metadata.message_type != MessageType::Query || !self.allows_query_from(from.ip())
        {
            return Ok(None);
        }
        let private = matches!(self.visibility, Visibility::SameAccountOnly { .. });
        let legacy = from.port() != MDNS_PORT;
        let qu = requests_unicast(message);
        // Xiaomi's ephemeral QU browser and directed port-5353 discovery use
        // a single PTR answer with the target records in the additional section.
        if (qu || (private && !legacy)) && is_lyra_browse(message) {
            return Ok(Some((
                self.lyra_browse_reply(from, wire::RECORD_TTL)?,
                true,
            )));
        }

        let mut reply = self.reply_for(message);
        if reply.answers.is_empty() {
            return Ok(None);
        }
        let directed = private || legacy || qu;
        if directed
            && reply
                .answers
                .iter()
                .any(|r| r.record_type() == RecordType::A)
        {
            let source = route_source(from)?;
            reply.answers.retain(|r| r.record_type() != RecordType::A);
            reply.add_answer(wire::a_record(self.host.clone(), source, wire::RECORD_TTL));
        }
        if legacy {
            format_legacy_reply(message, &mut reply);
        }
        Ok(Some((reply, directed)))
    }
}

/// Restrict a multicast response to addresses reachable on its outgoing link.
fn scope_addresses(message: &mut Message, iface: Ipv4Addr) {
    for section in [&mut message.answers, &mut message.additionals] {
        section.retain(|record| !matches!(&record.data, RData::A(addr) if addr.0 != iface));
    }
}

/// Extracts peer IP addresses from an incoming mDNS `Response` whose `AppData`
/// belongs to another device under the same Xiaomi account (`expected_hash`).
fn matching_same_account_ips(
    message: &Message,
    from: IpAddr,
    local_did: DidShort,
    expected_hash: [u8; 2],
) -> Vec<IpAddr> {
    // Additional A records can belong to unrelated hosts or another network.
    // Only the datagram's sender is a candidate for a directed reply.
    let matched = wire::read(message).into_iter().any(|found| {
        matches!(found, wire::Found::Txt { txt, instance }
            if instance.ends_with(&format!(".{SERVICE_TYPE}"))
                && txt.advert.as_ref().is_some_and(|advert|
                    advert.device_id() != local_did && advert.account_hash() == expected_hash))
    });
    if matched { vec![from] } else { Vec::new() }
}

fn requests_unicast(message: &Message) -> bool {
    message
        .queries
        .iter()
        .all(hickory_proto::op::Query::mdns_unicast_response)
}

fn is_lyra_browse(message: &Message) -> bool {
    message.metadata.id == 0
        && message.queries.len() == 1
        && message.queries[0].query_type() == RecordType::PTR
        && wire::normalise(message.queries[0].name()) == SERVICE_TYPE
}

/// Returns the IPv4 source the OS would use to reach this peer, without
/// transmitting any data. Shared by discovery and authenticated LAN registration.
pub fn route_source(peer: SocketAddr) -> io::Result<Ipv4Addr> {
    let route = UdpSocket::bind("0.0.0.0:0")?;
    route.connect(peer)?;
    let SocketAddr::V4(source) = route.local_addr()? else {
        return Err(io::Error::other("no IPv4 route to mDNS peer"));
    };
    Ok(*source.ip())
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
    use mc_proto::discovery::{Advert, SERVICE_TYPE};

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
            .lyra_browse_reply("127.0.0.1:35500".parse().unwrap(), wire::RECORD_TTL)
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
        assert_eq!(reply.additionals.len(), 3, "only publish the IPv4 listener");
        assert!(
            reply
                .additionals
                .iter()
                .all(|record| record.mdns_cache_flush && record.ttl == 120)
        );
    }

    fn loopback_responder() -> Responder {
        let mut txt = sample_txt();
        txt.timestamp_ms = Some(1);
        Responder::with_socket(
            MdnsSocket::bind_ephemeral(Duration::from_millis(100)).unwrap(),
            DidShort::parse("0F1E2D3C").unwrap(),
            txt,
            vec!["10.1.1.2".parse().unwrap(), "192.168.1.4".parse().unwrap()],
        )
        .unwrap()
    }

    #[test]
    fn multicast_only_advertises_the_outgoing_address_even_on_withdrawal() {
        let responder = loopback_responder();
        for ttl in [wire::RECORD_TTL, 0] {
            for &iface in &responder.addresses {
                let mut message = responder.announcement(ttl);
                scope_addresses(&mut message, iface);
                let packet = Message::from_vec(&encode(&message).unwrap()).unwrap();
                assert_eq!(packet.answers.len(), 4);
                assert!(packet.answers.iter().all(|record| record.ttl == ttl));
                assert!(
                    packet
                        .answers
                        .iter()
                        .any(|record| matches!(&record.data, RData::A(addr) if addr.0 == iface))
                );
            }
        }
    }

    #[test]
    fn windows_account_refresh_reaches_known_peer_in_both_visibility_modes() {
        use mc_proto::discovery::{ComputerAdvert, TYPE_OTHER_PC};

        let mut responder = loopback_responder();
        let hash = [0xa1, 0xb2];
        let mut pc = ComputerAdvert::with_account(responder.did, hash, "WIN-LAPTOP", 60_868);
        pc.device_type = TYPE_OTHER_PC;
        responder.txt.insert(
            mc_proto::discovery::TXT_KEY_APP_DATA,
            &pc.to_base64(responder.did, "WIN-LAPTOP"),
        );
        let phone = UdpSocket::bind("127.0.0.1:0").unwrap();
        phone
            .set_read_timeout(Some(Duration::from_secs(1)))
            .unwrap();
        let peer = phone.local_addr().unwrap();
        for visibility in [
            Visibility::Everyone,
            Visibility::SameAccountOnly {
                account_hash: Some(hash),
            },
        ] {
            responder.set_visibility(visibility);
            responder.allowed_ips.clear();
            assert!(!responder.refresh_known_peer(peer).unwrap());
            responder.allowed_ips.insert(peer.ip());
            assert!(responder.refresh_known_peer(peer).unwrap());
            let mut buf = [0; 2048];
            let received = phone.recv(&mut buf).unwrap();
            let packet = Message::from_vec(&buf[..received]).unwrap();
            let found = wire::read(&packet);
            assert!(found.iter().any(|f| matches!(
                f,
                wire::Found::Target {
                    port: MDNS_PORT,
                    ..
                }
            )));
            let advert = found
                .iter()
                .find_map(|f| match f {
                    wire::Found::Txt { txt, .. } if txt.timestamp_ms > Some(1) => {
                        txt.advert.as_ref()
                    }
                    _ => None,
                })
                .unwrap();
            assert_eq!(&advert.as_bytes()[..3], &[0, 0x41, TYPE_OTHER_PC]);
            assert_eq!(advert.device_id(), responder.did);
            assert_eq!(advert.model_name(), Some("WIN-LAPTOP"));
            assert_eq!(advert.account_hash(), hash);
            assert_eq!(advert.link_port(), Some(60_868));
        }
    }

    #[test]
    fn own_browser_does_not_count_as_a_remote_probe_or_learn_our_ip() {
        let mut responder = loopback_responder();
        let browser = UdpSocket::bind("127.0.0.1:0").unwrap();
        let target = SocketAddr::from((
            Ipv4Addr::LOCALHOST,
            responder.socket.local_addr().unwrap().port(),
        ));
        let query = wire::unicast_query(&wire::service_name(), RecordType::PTR);
        let bytes = encode(&query).unwrap();
        // First verify this test socket can actually deliver a remote query.
        responder
            .allowed_ips
            .insert(browser.local_addr().unwrap().ip());
        browser.send_to(&bytes, target).unwrap();
        let reply = responder.poll_with_report().unwrap();
        assert!(reply.known_source && reply.directed && reply.sent_records >= 4);

        responder.allowed_ips.clear();
        responder.addresses.push(Ipv4Addr::LOCALHOST);
        responder.allow_peer_ip(browser.local_addr().unwrap().ip());
        assert!(responder.allowed_ips.is_empty());
        for visibility in [
            Visibility::Everyone,
            Visibility::SameAccountOnly { account_hash: None },
        ] {
            responder.set_visibility(visibility);
            browser.send_to(&bytes, target).unwrap();
            let report = responder.poll_with_report().unwrap();
            assert_eq!(report.sent_records, 0);
            assert!(!report.filtered_browse);
        }
    }

    #[test]
    fn private_browse_uses_the_return_route_only_for_allowed_peers() {
        let mut responder = loopback_responder();
        let phone: SocketAddr = "127.0.0.1:5353".parse().unwrap();
        let ephemeral: SocketAddr = "127.0.0.1:35500".parse().unwrap();
        let qm = wire::query(&wire::service_name(), RecordType::PTR);
        let qu = wire::unicast_query(&wire::service_name(), RecordType::PTR);
        responder.set_visibility(Visibility::SameAccountOnly {
            account_hash: Some([1, 2]),
        });
        assert!(!responder.reannounce_peer_ip(phone.ip()).unwrap());
        assert!(responder.filtered_browse(&qu, ephemeral));
        let unrelated = wire::query(&Name::from_str("printer.local.").unwrap(), RecordType::A);
        assert!(!responder.filtered_browse(&unrelated, ephemeral));
        assert!(responder.query_reply(&qu, ephemeral).unwrap().is_none());
        assert!(responder.query_reply(&qm, phone).unwrap().is_none());
        responder.allowed_ips.insert(phone.ip());
        assert!(!responder.filtered_browse(&qu, ephemeral));
        for (query, source) in [(&qu, ephemeral), (&qu, phone), (&qm, phone)] {
            let (reply, directed) = responder.query_reply(query, source).unwrap().unwrap();
            assert!(directed);
            assert_eq!(reply.answers.len(), 1);
            assert_eq!(reply.answers[0].record_type(), RecordType::PTR);
            assert!(reply.additionals.iter().all(|r| r.mdns_cache_flush));
            let found = wire::read(&reply);
            let addresses: Vec<_> = found
                .iter()
                .filter_map(|f| match f {
                    wire::Found::Address { address, .. } => Some(*address),
                    _ => None,
                })
                .collect();
            assert_eq!(addresses, [std::net::Ipv4Addr::LOCALHOST]);
            assert!(found.iter().any(|f| matches!(
                f,
                wire::Found::Target {
                    port: MDNS_PORT,
                    ..
                }
            )));
            assert!(found.iter().any(|f| matches!(f, wire::Found::Txt {txt, ..}
                if txt.timestamp_ms > Some(1) && txt.appdata_base64 == responder.txt.appdata_base64
            )));
        }
        let goodbye = responder.lyra_browse_reply(phone, 0).unwrap();
        assert!(
            goodbye
                .answers
                .iter()
                .chain(&goodbye.additionals)
                .all(|r| r.ttl == 0)
        );
    }

    #[test]
    fn ordinary_multicast_and_legacy_questions_keep_their_dns_semantics() {
        let mut responder = loopback_responder();
        responder.txt.timestamp_ms = None;
        let phone: SocketAddr = "127.0.0.1:5353".parse().unwrap();
        let mut query = wire::query(&wire::service_name(), RecordType::PTR);
        assert!(!responder.reannounce_peer_ip(phone.ip()).unwrap());
        responder.allowed_ips.insert(phone.ip());
        let (reply, directed) = responder.query_reply(&query, phone).unwrap().unwrap();
        assert!(!directed);
        assert_eq!(reply.answers, responder.records());
        assert_eq!(reply.additionals, [] as [hickory_proto::rr::Record; 0]);

        query.metadata.id = 42;
        let legacy = "127.0.0.1:35500".parse().unwrap();
        let (reply, directed) = responder.query_reply(&query, legacy).unwrap().unwrap();
        assert!(directed);
        assert_eq!(reply.metadata.id, 42);
        assert_eq!(reply.queries, query.queries);
        assert!(
            reply
                .answers
                .iter()
                .all(|r| r.ttl == 10 && !r.mdns_cache_flush)
        );
        assert_eq!(
            reply
                .answers
                .iter()
                .filter(|r| r.record_type() == RecordType::A)
                .count(),
            1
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

    #[test]
    fn same_account_only_learns_matching_phone_and_blocks_strangers() {
        let Some(mut responder) = responder() else {
            return;
        };
        let own_ip = IpAddr::V4(std::net::Ipv4Addr::new(192, 168, 1, 50));
        let stranger_ip = IpAddr::V4(std::net::Ipv4Addr::new(192, 168, 1, 99));

        // Sample phone advert in `sample_txt()` has account hash `b1 a2`? Decode it directly.
        let sample_advert =
            Advert::from_base64("AkEBGis8TaGyAAjZP7dsAwEDGgoDAYwXAQEgIwAjApS4AglYaWFvbWkgOTk=")
                .unwrap();
        let expected_hash = sample_advert.account_hash();
        let wrong_hash = [expected_hash[0] ^ 0xFF, expected_hash[1]];

        responder.set_visibility(Visibility::SameAccountOnly {
            account_hash: Some(expected_hash),
        });
        assert!(!responder.allows_query_from(own_ip));
        assert!(!responder.allows_query_from(stranger_ip));

        // Build a synthetic mDNS Response carrying `sample_txt()` + A record.
        let mut response = Message::response(0, hickory_proto::op::OpCode::Query);
        let inst = Name::from_str("1A2B3C4D._lyra-mdns._udp.local.").unwrap();
        let host = Name::from_str("1A2B3C4D.local.").unwrap();
        response.add_answer(wire::txt_record(inst, &sample_txt(), wire::RECORD_TTL));
        response.add_additional(wire::a_record(
            host,
            std::net::Ipv4Addr::new(192, 168, 1, 50),
            wire::RECORD_TTL,
        ));

        // The additional section can carry addresses for other hosts. These
        // must never be admitted alongside the sender.
        response.add_additional(wire::a_record(
            Name::from_str("printer.local.").unwrap(),
            Ipv4Addr::new(192, 168, 1, 99),
            wire::RECORD_TTL,
        ));

        // Stranger account hash does not match.
        assert_eq!(
            matching_same_account_ips(&response, stranger_ip, responder.did, wrong_hash),
            Vec::<IpAddr>::new()
        );

        // Matching account hash extracts the phone IP and allows unicast queries.
        let learned = matching_same_account_ips(&response, own_ip, responder.did, expected_hash);
        assert_eq!(learned, vec![own_ip]);
        for ip in learned {
            responder.allowed_ips.insert(ip);
        }
        assert!(responder.allows_query_from(own_ip));
        assert!(!responder.allows_query_from(stranger_ip));
    }
}
