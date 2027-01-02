//! Cross-platform kernel readiness wait over a slice of UDP sockets.
//!
//! Lets the daemon's receive loop block with **zero** idle CPU wakeups on
//! both its main KCP socket and the mDNS `:5353` socket at the same time,
//! waking immediately when either receives a datagram (or a 1-byte loopback
//! nudge) or when the next exact protocol deadline arrives.

use std::io;
use std::net::UdpSocket;
use std::time::Duration;

/// Waits until at least one socket in `sockets` is readable, or until `timeout`
/// elapses (`None` blocks indefinitely until a socket becomes readable).
///
/// Returns a bitmask where bit `i` is set if `sockets[i]` reported readable
/// (or error/hangup, so the caller drains it). At most 64 sockets are tracked.
pub(crate) fn wait_readable_mask(
    sockets: &[&UdpSocket],
    timeout: Option<Duration>,
) -> io::Result<u64> {
    if sockets.is_empty() {
        if let Some(duration) = timeout {
            std::thread::sleep(duration);
        }
        return Ok(0);
    }
    let timeout_ms = match timeout {
        None => -1,
        Some(dur) => i32::try_from(dur.as_millis().min(i32::MAX as u128)).unwrap_or(i32::MAX),
    };
    wait_readable_impl(&sockets[..sockets.len().min(64)], timeout_ms)
}

#[cfg(unix)]
#[allow(unsafe_code)]
fn wait_readable_impl(sockets: &[&UdpSocket], timeout_ms: i32) -> io::Result<u64> {
    use std::os::unix::io::AsRawFd;

    const POLLIN: i16 = 0x0001;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct PollFd {
        fd: std::ffi::c_int,
        events: i16,
        revents: i16,
    }

    unsafe extern "C" {
        fn poll(
            fds: *mut PollFd,
            nfds: std::ffi::c_uint,
            timeout: std::ffi::c_int,
        ) -> std::ffi::c_int;
    }

    let mut fds: Vec<PollFd> = sockets
        .iter()
        .map(|s| PollFd {
            fd: s.as_raw_fd(),
            events: POLLIN,
            revents: 0,
        })
        .collect();
    let count = std::ffi::c_uint::try_from(fds.len()).unwrap_or(std::ffi::c_uint::MAX);
    // SAFETY: `fds` is a valid mutable slice of `count` `PollFd` structs owned by this call.
    let rc = unsafe { poll(fds.as_mut_ptr(), count, timeout_ms) };
    if rc < 0 {
        let err = io::Error::last_os_error();
        if err.kind() == io::ErrorKind::Interrupted {
            return Ok(0);
        }
        return Err(err);
    }
    let mut mask = 0_u64;
    if rc > 0 {
        for (idx, pfd) in fds.iter().enumerate() {
            if pfd.revents != 0 {
                mask |= 1_u64 << idx;
            }
        }
    }
    Ok(mask)
}

#[cfg(windows)]
#[allow(unsafe_code)]
fn wait_readable_impl(sockets: &[&UdpSocket], timeout_ms: i32) -> io::Result<u64> {
    use std::os::windows::io::AsRawSocket;

    const POLLRDNORM: i16 = 0x0100;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct WsaPollFd {
        fd: usize,
        events: i16,
        revents: i16,
    }

    #[link(name = "ws2_32")]
    unsafe extern "system" {
        fn WSAPoll(fd_array: *mut WsaPollFd, fds: u32, timeout: i32) -> i32;
    }

    let mut fds: Vec<WsaPollFd> = sockets
        .iter()
        .map(|s| WsaPollFd {
            #[allow(clippy::cast_possible_truncation)]
            fd: s.as_raw_socket() as usize,
            events: POLLRDNORM,
            revents: 0,
        })
        .collect();
    let count = u32::try_from(fds.len()).unwrap_or(u32::MAX);
    // SAFETY: `fds` is a valid mutable slice of `count` `WsaPollFd` structs owned by this call.
    let rc = unsafe { WSAPoll(fds.as_mut_ptr(), count, timeout_ms) };
    if rc < 0 {
        return Err(io::Error::last_os_error());
    }
    let mut mask = 0_u64;
    if rc > 0 {
        for (idx, pfd) in fds.iter().enumerate() {
            if pfd.revents != 0 {
                mask |= 1_u64 << idx;
            }
        }
    }
    Ok(mask)
}

#[cfg(not(any(unix, windows)))]
fn wait_readable_impl(_sockets: &[&UdpSocket], timeout_ms: i32) -> io::Result<u64> {
    let dur = if timeout_ms < 0 {
        Duration::from_millis(200)
    } else {
        Duration::from_millis(u64::try_from(timeout_ms).unwrap_or(200))
    };
    std::thread::sleep(dur);
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn wait_readable_blocks_until_timeout_and_wakes_immediately_with_exact_mask() {
        let s1 = UdpSocket::bind("127.0.0.1:0").expect("bind s1");
        let s2 = UdpSocket::bind("127.0.0.1:0").expect("bind s2");
        let sender = UdpSocket::bind("127.0.0.1:0").expect("bind sender");
        let addr1 = s1.local_addr().unwrap();
        let addr2 = s2.local_addr().unwrap();

        let started = Instant::now();
        let mask = wait_readable_mask(&[&s1, &s2], Some(Duration::from_millis(120))).unwrap();
        assert_eq!(mask, 0);
        assert!(started.elapsed() >= Duration::from_millis(90));

        let t1 = Instant::now();
        sender.send_to(&[1_u8], addr2).unwrap();
        let mask = wait_readable_mask(&[&s1, &s2], Some(Duration::from_secs(5))).unwrap();
        assert_eq!(mask, 0b10);
        assert!(t1.elapsed() < Duration::from_millis(200));
        let mut buf = [0_u8; 8];
        let _ = s2.recv_from(&mut buf);

        let t2 = Instant::now();
        sender.send_to(&[2_u8], addr1).unwrap();
        let mask = wait_readable_mask(&[&s1, &s2], Some(Duration::from_secs(5))).unwrap();
        assert_eq!(mask, 0b01);
        assert!(t2.elapsed() < Duration::from_millis(200));
        let _ = s1.recv_from(&mut buf);
    }
}
