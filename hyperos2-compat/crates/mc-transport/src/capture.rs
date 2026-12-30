//! Reading UDP datagrams out of a libpcap file.
//!
//! Captures are how the link layer was decoded in the first place, so the tooling
//! to read one back is part of the protocol work rather than a side quest: the
//! same code that produced the test vectors can inspect the next capture.
//!
//! Only what is needed is supported — classic libpcap, Ethernet, IPv4, UDP, no
//! VLAN tags and no IPv6. Anything else is skipped rather than misparsed.

use std::net::Ipv4Addr;

/// One UDP datagram lifted out of a capture.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Datagram {
    /// Source address and port.
    pub source: (Ipv4Addr, u16),
    /// Destination address and port.
    pub destination: (Ipv4Addr, u16),
    /// UDP payload.
    pub payload: Vec<u8>,
}

/// Something that went wrong reading a capture.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum CaptureError {
    /// The file is shorter than a libpcap header.
    #[error("file is too short to be a capture")]
    Short,
    /// The magic number is not one this reader understands.
    #[error("unsupported capture magic {0:#010x}")]
    Magic(u32),
}

/// Link types this reader can walk.
const LINKTYPE_ETHERNET: u32 = 1;

/// Ethertype for IPv4.
const ETHERTYPE_IPV4: u16 = 0x0800;

/// Protocol number for UDP.
const IPPROTO_UDP: u8 = 17;

/// Reads a libpcap file and returns every UDP datagram in it.
pub fn datagrams(file: &[u8]) -> Result<Vec<Datagram>, CaptureError> {
    if file.len() < 24 {
        return Err(CaptureError::Short);
    }
    let magic = u32::from_le_bytes([file[0], file[1], file[2], file[3]]);
    // 0xa1b2c3d4 in either byte order is a microsecond-resolution capture;
    // 0xa1b23c4d is the nanosecond variant, which has the same layout.
    let big_endian = match magic {
        0xa1b2_c3d4 | 0xa1b2_3c4d => false,
        0xd4c3_b2a1 | 0x4d3c_b2a1 => true,
        other => return Err(CaptureError::Magic(other)),
    };
    let read_u32 = |bytes: &[u8]| -> u32 {
        let array = [bytes[0], bytes[1], bytes[2], bytes[3]];
        if big_endian {
            u32::from_be_bytes(array)
        } else {
            u32::from_le_bytes(array)
        }
    };
    let link_type = read_u32(&file[20..24]);
    if link_type != LINKTYPE_ETHERNET {
        return Ok(Vec::new());
    }

    let mut datagrams = Vec::new();
    let mut offset = 24;
    while offset + 16 <= file.len() {
        let included = read_u32(&file[offset + 8..offset + 12]) as usize;
        offset += 16;
        let end = match offset.checked_add(included) {
            Some(end) if end <= file.len() => end,
            // A capture still being written ends mid-record; the datagrams read
            // so far are still valid, so stop rather than fail.
            _ => break,
        };
        if let Some(datagram) = parse_frame(&file[offset..end]) {
            datagrams.push(datagram);
        }
        offset = end;
    }
    Ok(datagrams)
}

/// Extracts a UDP datagram from one Ethernet frame.
fn parse_frame(frame: &[u8]) -> Option<Datagram> {
    if frame.len() < 14 {
        return None;
    }
    let ethertype = u16::from_be_bytes([frame[12], frame[13]]);
    if ethertype != ETHERTYPE_IPV4 {
        return None;
    }
    let ip = &frame[14..];
    if ip.len() < 20 {
        return None;
    }
    let header_len = usize::from(ip[0] & 0x0F) * 4;
    if header_len < 20 || ip.len() < header_len {
        return None;
    }
    if ip[9] != IPPROTO_UDP {
        return None;
    }
    let source_ip = Ipv4Addr::new(ip[12], ip[13], ip[14], ip[15]);
    let destination_ip = Ipv4Addr::new(ip[16], ip[17], ip[18], ip[19]);

    let udp = &ip[header_len..];
    if udp.len() < 8 {
        return None;
    }
    let source_port = u16::from_be_bytes([udp[0], udp[1]]);
    let destination_port = u16::from_be_bytes([udp[2], udp[3]]);
    let length = usize::from(u16::from_be_bytes([udp[4], udp[5]]));
    if length < 8 || udp.len() < length {
        return None;
    }
    Some(Datagram {
        source: (source_ip, source_port),
        destination: (destination_ip, destination_port),
        payload: udp[8..length].to_vec(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Builds a capture around one Ethernet/IPv4/UDP payload.
    fn capture_with(payload: &[u8], source_port: u16, destination_port: u16) -> Vec<u8> {
        let udp_len = 8 + payload.len();
        let mut frame = Vec::new();
        frame.extend_from_slice(&[0; 12]); // addresses
        frame.extend_from_slice(&ETHERTYPE_IPV4.to_be_bytes());
        let mut ip = vec![0x45, 0, 0, 0, 0, 0, 0, 0, 64, IPPROTO_UDP, 0, 0];
        ip.extend_from_slice(&[192, 168, 1, 6]);
        ip.extend_from_slice(&[192, 168, 1, 4]);
        let total = 20 + udp_len;
        ip[2..4].copy_from_slice(&u16::try_from(total).unwrap().to_be_bytes());
        frame.extend_from_slice(&ip);
        frame.extend_from_slice(&source_port.to_be_bytes());
        frame.extend_from_slice(&destination_port.to_be_bytes());
        frame.extend_from_slice(&u16::try_from(udp_len).unwrap().to_be_bytes());
        frame.extend_from_slice(&0_u16.to_be_bytes());
        frame.extend_from_slice(payload);

        let mut file = Vec::new();
        file.extend_from_slice(&0xa1b2_c3d4_u32.to_le_bytes());
        file.extend_from_slice(&[0; 16]);
        file.extend_from_slice(&LINKTYPE_ETHERNET.to_le_bytes());
        file.extend_from_slice(&[0; 8]); // timestamps
        file.extend_from_slice(&u32::try_from(frame.len()).unwrap().to_le_bytes());
        file.extend_from_slice(&u32::try_from(frame.len()).unwrap().to_le_bytes());
        file.extend_from_slice(&frame);
        file
    }

    #[test]
    fn reads_a_datagram_out_of_a_synthetic_capture() {
        let file = capture_with(b"hello", 55059, 55579);
        let datagrams = datagrams(&file).expect("parses");
        assert_eq!(datagrams.len(), 1);
        let datagram = &datagrams[0];
        assert_eq!(datagram.source, (Ipv4Addr::new(192, 168, 1, 6), 55059));
        assert_eq!(datagram.destination, (Ipv4Addr::new(192, 168, 1, 4), 55579));
        assert_eq!(datagram.payload, b"hello");
    }

    #[test]
    fn reads_several_datagrams_in_order() {
        let mut file = capture_with(b"one", 1, 2);
        let second = capture_with(b"two", 3, 4);
        file.extend_from_slice(&second[24..]);
        let datagrams = datagrams(&file).expect("parses");
        assert_eq!(datagrams.len(), 2);
        assert_eq!(datagrams[0].payload, b"one");
        assert_eq!(datagrams[1].payload, b"two");
    }

    #[test]
    fn a_capture_cut_mid_record_still_yields_its_datagrams() {
        let mut file = capture_with(b"one", 1, 2);
        let second = capture_with(b"two", 3, 4);
        // Append only half of the second record: what a live capture looks like.
        file.extend_from_slice(&second[24..second.len() - 3]);
        let datagrams = datagrams(&file).expect("parses what is complete");
        assert_eq!(datagrams.len(), 1);
        assert_eq!(datagrams[0].payload, b"one");
    }

    #[test]
    fn rejects_a_short_or_foreign_file() {
        assert_eq!(datagrams(&[0; 4]), Err(CaptureError::Short));
        let mut file = capture_with(b"x", 1, 2);
        file[0..4].copy_from_slice(&0xdead_beef_u32.to_le_bytes());
        assert!(matches!(datagrams(&file), Err(CaptureError::Magic(_))));
    }

    /// Offset of the first frame: 24-byte file header plus a 16-byte record header.
    const FRAME_START: usize = 24 + 16;

    #[test]
    fn skips_non_udp_frames() {
        let mut file = capture_with(b"x", 1, 2);
        // The IP protocol byte sits 9 bytes into the IP header.
        file[FRAME_START + 14 + 9] = 6;
        assert_eq!(datagrams(&file).expect("parses").len(), 0);
    }
}
