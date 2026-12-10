//! The multicast socket lyra discovery runs on.
//!
//! Two things matter here and are easy to get wrong:
//!
//! * lyra answers on the mDNS group, so the socket has to join `224.0.0.251:5353`
//!   on every IPv4 interface. This Mac runs two interfaces on the same subnet
//!   (`en0` 10.0.0.4 and `en5` 10.0.0.2), so joining only one loses half
//!   the traffic.
//! * `SO_REUSEPORT` is required because the vendor app, `mDNSResponder` and
//!   Chromium all bind 5353 as well. Multicast datagrams fan out to every socket
//!   in the group, so sharing the port does not hide traffic from anyone.

use std::io;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, UdpSocket};
use std::time::Duration;

use socket2::{Domain, Protocol, Socket, Type};

/// The mDNS group every lyra service talks on.
pub const MDNS_GROUP: Ipv4Addr = Ipv4Addr::new(224, 0, 0, 251);

/// The mDNS port.
pub const MDNS_PORT: u16 = 5353;

/// A UDP socket joined to the mDNS group on all IPv4 interfaces.
#[derive(Debug)]
pub struct MdnsSocket {
    socket: UdpSocket,
    interfaces: Vec<Ipv4Addr>,
}

impl MdnsSocket {
    /// Binds `0.0.0.0:5353`, reusing the port, and joins the group per interface.
    pub fn bind() -> io::Result<Self> {
        Self::bind_with_timeout(Duration::from_millis(500))
    }

    /// Like [`MdnsSocket::bind`] but with an explicit read timeout.
    pub fn bind_with_timeout(timeout: Duration) -> io::Result<Self> {
        let socket = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
        socket.set_reuse_address(true)?;
        // SO_REUSEPORT is Unix-only; on Windows SO_REUSEADDR already lets
        // several UDP sockets share the multicast port.
        #[cfg(unix)]
        socket.set_reuse_port(true)?;
        socket.bind(&SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, MDNS_PORT).into())?;

        let mut interfaces = Vec::new();
        for address in local_ipv4() {
            // A failure here means the interface does not support multicast;
            // that is not fatal, so keep the ones that work.
            if socket.join_multicast_v4(&MDNS_GROUP, &address).is_ok() {
                interfaces.push(address);
            }
        }
        // 224.0.0.251 is link-local, so one hop is all that is needed.
        socket.set_multicast_loop_v4(true)?;
        socket.set_multicast_ttl_v4(2)?;
        if timeout.is_zero() {
            socket.set_nonblocking(true)?;
        } else {
            socket.set_read_timeout(Some(timeout))?;
        }

        Ok(Self {
            socket: socket.into(),
            interfaces,
        })
    }

    /// Binds an ephemeral UDP port (`0.0.0.0:0`) for sending `QU=1` mDNS queries
    /// across all local IPv4 interfaces and receiving unicast replies.
    ///
    /// Pass `Duration::ZERO` for non-blocking reads.
    pub fn bind_ephemeral(timeout: Duration) -> io::Result<Self> {
        let socket = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
        socket.bind(&SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0).into())?;
        socket.set_multicast_ttl_v4(2)?;
        if timeout.is_zero() {
            socket.set_nonblocking(true)?;
        } else {
            socket.set_read_timeout(Some(timeout))?;
        }
        Ok(Self {
            socket: socket.into(),
            interfaces: local_ipv4(),
        })
    }

    /// The interfaces the group was joined on.
    #[must_use]
    pub fn interfaces(&self) -> &[Ipv4Addr] {
        &self.interfaces
    }

    /// Sends a message to the mDNS group across each joined IPv4 interface.
    pub fn send_multicast(&self, payload: &[u8]) -> io::Result<usize> {
        let target = SocketAddrV4::new(MDNS_GROUP, MDNS_PORT);
        if self.interfaces.is_empty() {
            return self.socket.send_to(payload, target);
        }
        let mut last_ok = None;
        let mut last_err = None;
        let sock_ref = socket2::SockRef::from(&self.socket);
        for &iface in &self.interfaces {
            let _ = sock_ref.set_multicast_if_v4(&iface);
            match self.socket.send_to(payload, target) {
                Ok(n) => last_ok = Some(n),
                Err(error) => last_err = Some(error),
            }
        }
        if let Some(n) = last_ok {
            Ok(n)
        } else {
            Err(last_err.unwrap_or_else(|| io::Error::other("no multicast interface succeeded")))
        }
    }

    /// Sends a message to a single peer.
    pub fn send_to(&self, payload: &[u8], target: SocketAddr) -> io::Result<usize> {
        self.socket.send_to(payload, target)
    }

    /// Receives one datagram.
    ///
    /// A read timeout is reported as `Ok(None)` so callers can keep polling
    /// without treating idleness as an error.
    pub fn recv(&self, buffer: &mut [u8]) -> io::Result<Option<(usize, SocketAddr)>> {
        match self.socket.recv_from(buffer) {
            Ok((length, from)) => Ok(Some((length, from))),
            Err(error)
                if error.kind() == io::ErrorKind::WouldBlock
                    || error.kind() == io::ErrorKind::TimedOut =>
            {
                Ok(None)
            }
            Err(error) => Err(error),
        }
    }
}

/// Interface-name fragments that mark virtual adapters (Hyper-V, WSL, ...).
///
/// Advertising their addresses makes phones dial unreachable IPs first, so
/// they are filtered out of discovery just like loopback.
const VIRTUAL_IF_HINTS: &[&str] = &[
    "vethernet",
    "wsl",
    "hyper-v",
    "vmware",
    "virtualbox",
    "docker",
    "loopback",
    "tap-",
];

/// Every reachable non-loopback, non-virtual IPv4 address this host has.
#[must_use]
pub fn local_ipv4() -> Vec<Ipv4Addr> {
    let Ok(interfaces) = if_addrs::get_if_addrs() else {
        return Vec::new();
    };
    let mut addresses: Vec<Ipv4Addr> = interfaces
        .into_iter()
        .filter(|interface| !interface.is_loopback())
        .filter(|interface| {
            let name = interface.name.to_ascii_lowercase();
            !VIRTUAL_IF_HINTS.iter().any(|hint| name.contains(hint))
        })
        .filter_map(|interface| match interface.addr {
            if_addrs::IfAddr::V4(v4) => Some(v4.ip),
            if_addrs::IfAddr::V6(_) => None,
        })
        .collect();
    addresses.sort();
    addresses.dedup();
    addresses
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constant_matches_mdns() {
        assert_eq!(MDNS_GROUP, Ipv4Addr::new(224, 0, 0, 251));
        assert_eq!(MDNS_PORT, 5353);
    }

    #[test]
    fn local_addresses_exclude_loopback_and_are_unique() {
        let addresses = local_ipv4();
        assert!(
            addresses.iter().all(|address| !address.is_loopback()),
            "loopback should be filtered out"
        );
        let mut sorted = addresses.clone();
        sorted.sort();
        sorted.dedup();
        assert_eq!(sorted, addresses, "addresses should be sorted and unique");
    }

    #[test]
    fn socket_binds_and_reports_interfaces() {
        // This machine has at least one IPv4 interface; if the group cannot be
        // joined the interface list is simply empty, which is still a valid bind.
        let socket = MdnsSocket::bind_with_timeout(Duration::from_millis(50));
        if let Ok(socket) = socket {
            assert!(socket.interfaces().len() <= local_ipv4().len());
        }
    }

    #[test]
    fn two_sockets_can_share_the_port() {
        let first = MdnsSocket::bind_with_timeout(Duration::from_millis(50));
        let second = MdnsSocket::bind_with_timeout(Duration::from_millis(50));
        assert!(first.is_ok(), "first bind should succeed: {first:?}");
        assert!(second.is_ok(), "second bind should succeed: {second:?}");
    }
}
