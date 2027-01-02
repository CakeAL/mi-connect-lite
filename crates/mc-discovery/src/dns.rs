//! Zero-dependency RFC 1035 / RFC 6762 mDNS wire codec.
//!
//! Covers only the subset `mi-connect-lite` exchanges over multicast DNS:
//! `PTR`, `SRV`, `TXT`, `A`, `AAAA`, and `ANY` queries, plus compression-pointer
//! decoding (with loop protection) and compression-enabled encoding.

use std::collections::HashMap;
use std::fmt;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::str::FromStr;

/// DNS `IN` class.
pub const CLASS_IN: u16 = 1;
/// RFC 6762 unicast-response (`QU`) bit on questions and cache-flush bit on RRs.
const MDNS_TOP_BIT: u16 = 0x8000;
/// Maximum label length allowed by RFC 1035.
const MAX_LABEL_LEN: usize = 63;
/// Maximum encoded domain name length allowed by RFC 1035 (including null byte).
const MAX_NAME_LEN: usize = 255;
/// Maximum compression pointer jumps permitted while decoding a single name.
const MAX_POINTER_JUMPS: usize = 16;
/// DNS header size in bytes.
const HEADER_LEN: usize = 12;

/// Error returned when decoding or constructing a DNS message or name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DnsError {
    /// Datagram ended before an expected header, label, or record field.
    Truncated,
    /// Name label exceeded 63 bytes or total name exceeded 255 bytes.
    InvalidName(String),
    /// Compression pointer was out of bounds or formed a loop.
    InvalidPointer,
    /// Packet exceeded the representable section counts.
    CountOverflow,
}

impl fmt::Display for DnsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Truncated => f.write_str("truncated DNS packet"),
            Self::InvalidName(msg) => write!(f, "invalid DNS name: {msg}"),
            Self::InvalidPointer => f.write_str("invalid DNS compression pointer"),
            Self::CountOverflow => f.write_str("DNS section count overflow"),
        }
    }
}

impl std::error::Error for DnsError {}

/// DNS message direction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MessageType {
    /// Query (`QR = 0`).
    Query,
    /// Response (`QR = 1`).
    Response,
}

/// DNS opcode subset.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpCode {
    /// Standard query (`opcode = 0`).
    Query,
    /// Any other opcode value.
    Other(u8),
}

/// DNS record type values used by mDNS discovery.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordType {
    /// IPv4 address (`1`).
    A,
    /// Service pointer (`12`).
    PTR,
    /// Text metadata (`16`).
    TXT,
    /// IPv6 address (`28`).
    AAAA,
    /// Service target (`33`).
    SRV,
    /// Wildcard query (`255`).
    ANY,
    /// Any other numeric record type.
    Other(u16),
}

impl RecordType {
    /// Converts a raw 16-bit wire value to [`RecordType`].
    #[must_use]
    pub const fn from_u16(raw: u16) -> Self {
        match raw {
            1 => Self::A,
            12 => Self::PTR,
            16 => Self::TXT,
            28 => Self::AAAA,
            33 => Self::SRV,
            255 => Self::ANY,
            other => Self::Other(other),
        }
    }

    /// Converts this record type to its 16-bit wire value.
    #[must_use]
    pub const fn to_u16(self) -> u16 {
        match self {
            Self::A => 1,
            Self::PTR => 12,
            Self::TXT => 16,
            Self::AAAA => 28,
            Self::SRV => 33,
            Self::ANY => 255,
            Self::Other(other) => other,
        }
    }
}

/// A parsed DNS domain name stored as individual raw labels (without root label).
#[derive(Debug, Clone, Default)]
pub struct Name {
    labels: Vec<Vec<u8>>,
    fqdn: bool,
}

impl Name {
    /// Returns the DNS root name (`.`).
    #[must_use]
    pub fn root() -> Self {
        Self {
            labels: Vec::new(),
            fqdn: true,
        }
    }

    /// Sets whether formatting includes a trailing dot.
    pub fn set_fqdn(&mut self, fqdn: bool) {
        self.fqdn = fqdn;
    }

    /// Returns the dotted UTF-8 string representation.
    #[must_use]
    pub fn to_utf8(&self) -> String {
        let mut out = self
            .labels
            .iter()
            .map(|l| String::from_utf8_lossy(l).into_owned())
            .collect::<Vec<_>>()
            .join(".");
        if self.fqdn && !out.is_empty() {
            out.push('.');
        }
        out
    }

    /// Returns a lowercased string without trailing dot for case-insensitive matching.
    #[must_use]
    pub fn normalise(&self) -> String {
        self.labels
            .iter()
            .map(|l| String::from_utf8_lossy(l).to_ascii_lowercase())
            .collect::<Vec<_>>()
            .join(".")
    }

    fn write_to(&self, out: &mut Vec<u8>, compress: &mut HashMap<String, usize>) {
        let mut idx = 0;
        while idx < self.labels.len() {
            let suffix = self.labels[idx..]
                .iter()
                .map(|l| String::from_utf8_lossy(l).to_ascii_lowercase())
                .collect::<Vec<_>>()
                .join(".");
            if let Some(&ptr) = compress.get(&suffix)
                && ptr < 0x4000
            {
                let word = 0xC000_u16 | u16::try_from(ptr).unwrap_or(0);
                out.extend_from_slice(&word.to_be_bytes());
                return;
            }
            if out.len() < 0x4000 {
                compress.insert(suffix, out.len());
            }
            let label = &self.labels[idx];
            out.push(u8::try_from(label.len()).unwrap_or(0));
            out.extend_from_slice(label);
            idx += 1;
        }
        out.push(0);
    }
}

impl PartialEq for Name {
    fn eq(&self, other: &Self) -> bool {
        if self.labels.len() != other.labels.len() {
            return false;
        }
        self.labels
            .iter()
            .zip(&other.labels)
            .all(|(a, b)| a.eq_ignore_ascii_case(b))
    }
}

impl Eq for Name {}

impl fmt::Display for Name {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_utf8())
    }
}

impl FromStr for Name {
    type Err = DnsError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let trimmed = s.trim();
        let fqdn = trimmed.ends_with('.');
        let core = trimmed.strip_suffix('.').unwrap_or(trimmed);
        if core.is_empty() {
            return Ok(Self::root());
        }
        let mut labels = Vec::new();
        let mut total_len = 1_usize; // root zero byte
        for raw in core.split('.') {
            if raw.is_empty() {
                return Err(DnsError::InvalidName(format!("empty label in {s:?}")));
            }
            if raw.len() > MAX_LABEL_LEN {
                return Err(DnsError::InvalidName(format!("label too long in {s:?}")));
            }
            total_len = total_len.saturating_add(1 + raw.len());
            if total_len > MAX_NAME_LEN {
                return Err(DnsError::InvalidName(format!("name too long: {s:?}")));
            }
            labels.push(raw.as_bytes().to_vec());
        }
        Ok(Self { labels, fqdn })
    }
}

/// A DNS question section entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Query {
    /// Queried domain name.
    pub name: Name,
    /// Requested record type.
    pub query_type: RecordType,
    /// Base DNS class (without the mDNS `QU` bit).
    pub query_class: u16,
    /// RFC 6762 unicast-response (`QU`) bit.
    pub mdns_unicast_response: bool,
}

impl Query {
    /// Creates an `IN` question with `QU = false`.
    #[must_use]
    pub const fn new(name: Name, query_type: RecordType) -> Self {
        Self {
            name,
            query_type,
            query_class: CLASS_IN,
            mdns_unicast_response: false,
        }
    }
}

/// Record payload variants used by mDNS discovery.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RData {
    /// `A` record IPv4 address.
    A(Ipv4Addr),
    /// `AAAA` record IPv6 address.
    AAAA(Ipv6Addr),
    /// `PTR` record target name.
    PTR(Name),
    /// `SRV` record target and service parameters.
    SRV {
        /// Priority (0 for mDNS lyra).
        priority: u16,
        /// Weight (0 for mDNS lyra).
        weight: u16,
        /// Service port.
        port: u16,
        /// Target hostname.
        target: Name,
    },
    /// `TXT` record character strings.
    TXT(Vec<Vec<u8>>),
    /// Unrecognized or unsupported RR payload kept opaque.
    Unknown {
        /// Raw 16-bit RR type.
        rtype: u16,
        /// Opaque RDATA bytes.
        data: Vec<u8>,
    },
}

impl RData {
    /// Returns the [`RecordType`] matching this payload.
    #[must_use]
    pub const fn record_type(&self) -> RecordType {
        match self {
            Self::A(_) => RecordType::A,
            Self::AAAA(_) => RecordType::AAAA,
            Self::PTR(_) => RecordType::PTR,
            Self::SRV { .. } => RecordType::SRV,
            Self::TXT(_) => RecordType::TXT,
            Self::Unknown { rtype, .. } => RecordType::Other(*rtype),
        }
    }
}

/// A DNS resource record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Record {
    /// Record owner name.
    pub name: Name,
    /// Cache TTL in seconds.
    pub ttl: u32,
    /// Base DNS class (without the mDNS cache-flush bit).
    pub rclass: u16,
    /// RFC 6762 cache-flush bit.
    pub mdns_cache_flush: bool,
    /// Parsed record payload.
    pub data: RData,
}

impl Record {
    /// Constructs a new `IN` resource record with cache-flush disabled.
    #[must_use]
    pub const fn from_rdata(name: Name, ttl: u32, data: RData) -> Self {
        Self {
            name,
            ttl,
            rclass: CLASS_IN,
            mdns_cache_flush: false,
            data,
        }
    }

    /// Returns this record's [`RecordType`].
    #[must_use]
    pub const fn record_type(&self) -> RecordType {
        self.data.record_type()
    }
}

/// A decoded or outgoing DNS message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    /// Transaction identifier (0 for mDNS).
    pub id: u16,
    /// Query or response.
    pub message_type: MessageType,
    /// Opcode (standard query = 0).
    pub opcode: OpCode,
    /// Authoritative answer (`AA`) flag.
    pub authoritative: bool,
    /// Question section.
    pub queries: Vec<Query>,
    /// Answer section.
    pub answers: Vec<Record>,
    /// Authority (NS) section.
    pub authorities: Vec<Record>,
    /// Additional section.
    pub additionals: Vec<Record>,
}

impl Message {
    /// Creates an empty query message with id `0`.
    #[must_use]
    pub const fn query() -> Self {
        Self {
            id: 0,
            message_type: MessageType::Query,
            opcode: OpCode::Query,
            authoritative: false,
            queries: Vec::new(),
            answers: Vec::new(),
            authorities: Vec::new(),
            additionals: Vec::new(),
        }
    }

    /// Creates an empty response message with the given id.
    #[must_use]
    pub const fn response(id: u16) -> Self {
        Self {
            id,
            message_type: MessageType::Response,
            opcode: OpCode::Query,
            authoritative: false,
            queries: Vec::new(),
            answers: Vec::new(),
            authorities: Vec::new(),
            additionals: Vec::new(),
        }
    }

    /// Decodes a DNS message from raw wire bytes.
    pub fn from_vec(packet: &[u8]) -> Result<Self, DnsError> {
        if packet.len() < HEADER_LEN {
            return Err(DnsError::Truncated);
        }
        let id = read_u16(packet, 0)?;
        let flags = read_u16(packet, 2)?;
        let qdcount = usize::from(read_u16(packet, 4)?);
        let ancount = usize::from(read_u16(packet, 6)?);
        let nscount = usize::from(read_u16(packet, 8)?);
        let additional_count = usize::from(read_u16(packet, 10)?);

        let message_type = if flags & 0x8000 != 0 {
            MessageType::Response
        } else {
            MessageType::Query
        };
        let raw_opcode = u8::try_from((flags >> 11) & 0x0F).unwrap_or(0);
        let opcode = if raw_opcode == 0 {
            OpCode::Query
        } else {
            OpCode::Other(raw_opcode)
        };
        let authoritative = flags & 0x0400 != 0;

        let mut cursor = HEADER_LEN;
        let mut queries = Vec::with_capacity(qdcount.min(64));
        for _ in 0..qdcount {
            let name = read_name(packet, &mut cursor)?;
            let qtype = RecordType::from_u16(read_u16_adv(packet, &mut cursor)?);
            let qclass_raw = read_u16_adv(packet, &mut cursor)?;
            queries.push(Query {
                name,
                query_type: qtype,
                query_class: qclass_raw & !MDNS_TOP_BIT,
                mdns_unicast_response: qclass_raw & MDNS_TOP_BIT != 0,
            });
        }

        let answers = read_records(packet, &mut cursor, ancount)?;
        let authorities = read_records(packet, &mut cursor, nscount)?;
        let additionals = read_records(packet, &mut cursor, additional_count)?;

        Ok(Self {
            id,
            message_type,
            opcode,
            authoritative,
            queries,
            answers,
            authorities,
            additionals,
        })
    }

    /// Encodes this DNS message into wire bytes using suffix name compression.
    pub fn to_vec(&self) -> Result<Vec<u8>, DnsError> {
        let qdcount = u16::try_from(self.queries.len()).map_err(|_| DnsError::CountOverflow)?;
        let ancount = u16::try_from(self.answers.len()).map_err(|_| DnsError::CountOverflow)?;
        let nscount = u16::try_from(self.authorities.len()).map_err(|_| DnsError::CountOverflow)?;
        let additional_count =
            u16::try_from(self.additionals.len()).map_err(|_| DnsError::CountOverflow)?;

        let mut flags = 0_u16;
        if self.message_type == MessageType::Response {
            flags |= 0x8000;
        }
        let op = match self.opcode {
            OpCode::Query => 0_u16,
            OpCode::Other(v) => u16::from(v & 0x0F),
        };
        flags |= op << 11;
        if self.authoritative {
            flags |= 0x0400;
        }

        let mut out = Vec::with_capacity(256);
        out.extend_from_slice(&self.id.to_be_bytes());
        out.extend_from_slice(&flags.to_be_bytes());
        out.extend_from_slice(&qdcount.to_be_bytes());
        out.extend_from_slice(&ancount.to_be_bytes());
        out.extend_from_slice(&nscount.to_be_bytes());
        out.extend_from_slice(&additional_count.to_be_bytes());

        let mut compress = HashMap::new();
        for q in &self.queries {
            q.name.write_to(&mut out, &mut compress);
            out.extend_from_slice(&q.query_type.to_u16().to_be_bytes());
            let mut qclass = q.query_class & !MDNS_TOP_BIT;
            if q.mdns_unicast_response {
                qclass |= MDNS_TOP_BIT;
            }
            out.extend_from_slice(&qclass.to_be_bytes());
        }

        for record in self
            .answers
            .iter()
            .chain(&self.authorities)
            .chain(&self.additionals)
        {
            write_record(record, &mut out, &mut compress)?;
        }
        Ok(out)
    }
}

fn read_records(packet: &[u8], cursor: &mut usize, count: usize) -> Result<Vec<Record>, DnsError> {
    let mut records = Vec::with_capacity(count.min(64));
    for _ in 0..count {
        let name = read_name(packet, cursor)?;
        let rtype_raw = read_u16_adv(packet, cursor)?;
        let rtype = RecordType::from_u16(rtype_raw);
        let rclass_raw = read_u16_adv(packet, cursor)?;
        let ttl = read_u32_adv(packet, cursor)?;
        let rdlength = usize::from(read_u16_adv(packet, cursor)?);
        let rdata_start = *cursor;
        let rdata_end = rdata_start
            .checked_add(rdlength)
            .ok_or(DnsError::Truncated)?;
        if rdata_end > packet.len() {
            return Err(DnsError::Truncated);
        }
        *cursor = rdata_end;

        let data = match rtype {
            RecordType::A if rdlength == 4 => RData::A(Ipv4Addr::new(
                packet[rdata_start],
                packet[rdata_start + 1],
                packet[rdata_start + 2],
                packet[rdata_start + 3],
            )),
            RecordType::AAAA if rdlength == 16 => {
                let mut octets = [0_u8; 16];
                octets.copy_from_slice(&packet[rdata_start..rdata_end]);
                RData::AAAA(Ipv6Addr::from(octets))
            }
            RecordType::PTR => {
                let mut sub = rdata_start;
                let target = read_name(packet, &mut sub)?;
                RData::PTR(target)
            }
            RecordType::SRV => {
                let mut sub = rdata_start;
                if sub + 6 > rdata_end {
                    return Err(DnsError::Truncated);
                }
                let priority = read_u16_adv(packet, &mut sub)?;
                let weight = read_u16_adv(packet, &mut sub)?;
                let port = read_u16_adv(packet, &mut sub)?;
                let target = read_name(packet, &mut sub)?;
                RData::SRV {
                    priority,
                    weight,
                    port,
                    target,
                }
            }
            RecordType::TXT => {
                let mut strings = Vec::new();
                let mut sub = rdata_start;
                while sub < rdata_end {
                    let len = usize::from(packet[sub]);
                    sub += 1;
                    let end = sub.checked_add(len).ok_or(DnsError::Truncated)?;
                    if end > rdata_end {
                        return Err(DnsError::Truncated);
                    }
                    strings.push(packet[sub..end].to_vec());
                    sub = end;
                }
                RData::TXT(strings)
            }
            _ => RData::Unknown {
                rtype: rtype_raw,
                data: packet[rdata_start..rdata_end].to_vec(),
            },
        };

        records.push(Record {
            name,
            ttl,
            rclass: rclass_raw & !MDNS_TOP_BIT,
            mdns_cache_flush: rclass_raw & MDNS_TOP_BIT != 0,
            data,
        });
    }
    Ok(records)
}

fn write_record(
    record: &Record,
    out: &mut Vec<u8>,
    compress: &mut HashMap<String, usize>,
) -> Result<(), DnsError> {
    record.name.write_to(out, compress);
    out.extend_from_slice(&record.record_type().to_u16().to_be_bytes());
    let mut rclass = record.rclass & !MDNS_TOP_BIT;
    if record.mdns_cache_flush {
        rclass |= MDNS_TOP_BIT;
    }
    out.extend_from_slice(&rclass.to_be_bytes());
    out.extend_from_slice(&record.ttl.to_be_bytes());

    let rdlen_pos = out.len();
    out.extend_from_slice(&0_u16.to_be_bytes());
    let data_start = out.len();

    match &record.data {
        RData::A(ip) => out.extend_from_slice(&ip.octets()),
        RData::AAAA(ip) => out.extend_from_slice(&ip.octets()),
        RData::PTR(target) => target.write_to(out, compress),
        RData::SRV {
            priority,
            weight,
            port,
            target,
        } => {
            out.extend_from_slice(&priority.to_be_bytes());
            out.extend_from_slice(&weight.to_be_bytes());
            out.extend_from_slice(&port.to_be_bytes());
            target.write_to(out, compress);
        }
        RData::TXT(entries) => {
            if entries.is_empty() {
                out.push(0);
            } else {
                for entry in entries {
                    let len = u8::try_from(entry.len()).map_err(|_| {
                        DnsError::InvalidName("TXT character string exceeds 255 bytes".to_owned())
                    })?;
                    out.push(len);
                    out.extend_from_slice(entry);
                }
            }
        }
        RData::Unknown { data, .. } => out.extend_from_slice(data),
    }

    let rdlen = u16::try_from(out.len() - data_start).map_err(|_| DnsError::CountOverflow)?;
    out[rdlen_pos..rdlen_pos + 2].copy_from_slice(&rdlen.to_be_bytes());
    Ok(())
}

fn read_name(packet: &[u8], cursor: &mut usize) -> Result<Name, DnsError> {
    let mut labels = Vec::new();
    let mut pos = *cursor;
    let mut jumped = false;
    let mut jumps = 0_usize;
    let mut total_len = 1_usize;

    loop {
        if pos >= packet.len() {
            return Err(DnsError::Truncated);
        }
        let len = packet[pos];
        if len == 0 {
            if !jumped {
                *cursor = pos + 1;
            }
            break;
        }
        if len & 0xC0 == 0xC0 {
            if pos + 1 >= packet.len() {
                return Err(DnsError::Truncated);
            }
            jumps += 1;
            if jumps > MAX_POINTER_JUMPS {
                return Err(DnsError::InvalidPointer);
            }
            let target = usize::from(u16::from_be_bytes([len & 0x3F, packet[pos + 1]]));
            if target >= packet.len() {
                return Err(DnsError::InvalidPointer);
            }
            if !jumped {
                *cursor = pos + 2;
                jumped = true;
            }
            pos = target;
            continue;
        }
        if len & 0xC0 != 0 {
            return Err(DnsError::InvalidName("unsupported label prefix".to_owned()));
        }
        let label_len = usize::from(len);
        let start = pos + 1;
        let end = start.checked_add(label_len).ok_or(DnsError::Truncated)?;
        if end > packet.len() {
            return Err(DnsError::Truncated);
        }
        total_len = total_len.saturating_add(1 + label_len);
        if total_len > MAX_NAME_LEN {
            return Err(DnsError::InvalidName(
                "decoded name exceeds 255 bytes".to_owned(),
            ));
        }
        labels.push(packet[start..end].to_vec());
        pos = end;
    }

    Ok(Name {
        labels,
        fqdn: false,
    })
}

fn read_u16(bytes: &[u8], offset: usize) -> Result<u16, DnsError> {
    let slice = bytes.get(offset..offset + 2).ok_or(DnsError::Truncated)?;
    Ok(u16::from_be_bytes([slice[0], slice[1]]))
}

fn read_u16_adv(bytes: &[u8], cursor: &mut usize) -> Result<u16, DnsError> {
    let val = read_u16(bytes, *cursor)?;
    *cursor += 2;
    Ok(val)
}

fn read_u32_adv(bytes: &[u8], cursor: &mut usize) -> Result<u32, DnsError> {
    let slice = bytes.get(*cursor..*cursor + 4).ok_or(DnsError::Truncated)?;
    *cursor += 4;
    Ok(u32::from_be_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_cyclic_and_oob_compression_pointers() {
        // Header + pointer pointing to itself at offset 12.
        let mut loop_pkt = vec![0_u8; 14];
        loop_pkt[5] = 1; // qdcount = 1
        loop_pkt[12] = 0xC0;
        loop_pkt[13] = 0x0C;
        assert_eq!(Message::from_vec(&loop_pkt), Err(DnsError::InvalidPointer));

        let mut oob_pkt = vec![0_u8; 14];
        oob_pkt[5] = 1;
        oob_pkt[12] = 0xC0;
        oob_pkt[13] = 0xFF;
        assert_eq!(Message::from_vec(&oob_pkt), Err(DnsError::InvalidPointer));
    }

    #[test]
    fn names_compare_case_insensitively() {
        let a = Name::from_str("1A2B3C4D._lyra-mdns._udp.local.").unwrap();
        let b = Name::from_str("1a2b3c4d._LYRA-MDNS._udp.local").unwrap();
        assert_eq!(a, b);
    }

    #[test]
    fn round_trips_srv_ptr_txt_a_aaaa_with_compression() {
        let mut msg = Message::response(0);
        msg.authoritative = true;
        let svc = Name::from_str("_lyra-mdns._udp.local.").unwrap();
        let inst = Name::from_str("1A2B3C4D._lyra-mdns._udp.local.").unwrap();
        let host = Name::from_str("1A2B3C4D.local.").unwrap();
        msg.answers
            .push(Record::from_rdata(svc, 120, RData::PTR(inst.clone())));
        let mut srv = Record::from_rdata(
            inst.clone(),
            120,
            RData::SRV {
                priority: 0,
                weight: 0,
                port: 5353,
                target: host.clone(),
            },
        );
        srv.mdns_cache_flush = true;
        msg.additionals.push(srv);
        msg.additionals.push(Record::from_rdata(
            inst,
            120,
            RData::TXT(vec![b"MediumType=256".to_vec()]),
        ));
        msg.additionals.push(Record::from_rdata(
            host.clone(),
            120,
            RData::A(Ipv4Addr::new(192, 168, 1, 10)),
        ));
        msg.additionals.push(Record::from_rdata(
            host,
            120,
            RData::AAAA("fe80::1".parse().unwrap()),
        ));

        let encoded = msg.to_vec().unwrap();
        let decoded = Message::from_vec(&encoded).unwrap();
        assert_eq!(decoded, msg);
    }
}
