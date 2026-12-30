//! Wi-Fi Display 1.0 (`MiPlay` WFD) RTSP/1.0 client and video receiver.
//!
//! Connects to the phone's `port` announced in `ProtoScreenConfigurationChanged`
//! (or `ProtoMirrorPort`), negotiates WFD `M1..M7` over TCP RTSP/1.0, and demuxes
//! the incoming `MP2T` RTP stream into [`VideoAccessUnit`]s.

use std::collections::BTreeMap;
use std::io::{self, ErrorKind, Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpStream, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crate::audio::AudioAccessUnit;
use crate::ts_demux::{
    MediaAccessUnit, RtpReorderBuffer, TsDemuxer, VideoAccessUnit, parse_rtp_packet,
};

/// Idle iteration budget. On Unix, `poll()` wakes immediately on TCP, UDP RTP,
/// or UDP RTCP data; on Windows, idle iterations wait on the UDP RTP socket
/// with a short kernel timeout once streaming starts.
#[cfg(windows)]
const READ_SLICE: Duration = Duration::from_millis(2);
#[cfg(not(windows))]
const READ_SLICE: Duration = Duration::from_millis(20);
const USER_AGENT: &str = "stagefright/1.1 (Linux;Android 4.1)";
/// Default `MiPlay` `RTPSender` media SSRC checked by `RTPSender::parseTSFB`.
const MIPLAY_DEFAULT_SSRC: u32 = 0xDEAD_BEEF;
/// RFC 3550 RTCP Receiver Report interval (matches `RTPSink::scheduleSendRR`).
const RTCP_RR_INTERVAL: Duration = Duration::from_secs(2);
/// RTSP M16 keepalive interval (well below `kSinkSessionTimeoutUs`).
const M16_KEEPALIVE_INTERVAL: Duration = Duration::from_secs(15);
/// Interval for logging non-zero RTP reorder / NACK / IDR counters.
const STATS_LOG_INTERVAL: Duration = Duration::from_secs(10);
/// If no video access unit arrives for this long while `playing`, send a
/// `wfd_idr_request` nudge to break `MiPlay` `TCPSession::mDropFrame` deadlocks
/// (where the phone drops all P-frames waiting for an IDR after backpressure).
const VIDEO_STALL_IDR_INTERVAL: Duration = Duration::from_secs(4);
/// Maximum `wfd_idr_request` nudges sent per silent video episode. Static
/// screens (such as a paused full-screen landscape video where Android hides
/// the status bar and produces zero frames) must not keep spamming IDR requests
/// or tear down a healthy RTSP session.
const VIDEO_STALL_MAX_IDR_NUDGES: u8 = 2;
/// Maximum time an RTSP control request (`M16` keepalive or `wfd_idr_request`)
/// may go completely unanswered (with zero media packets) before treating the
/// RTSP connection as dead and returning recoverable [`WfdError::Timeout`].
const RTSP_CONTROL_RESPONSE_TIMEOUT: Duration = Duration::from_secs(12);
/// Maximum RTSP header bytes buffered before treating a non-`$` stream as desynced.
const MAX_RTSP_HEADER_BYTES: usize = 64 * 1024;

/// Transport mode requested / active on the RTSP media stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RtpTransport {
    /// RTP-over-RTSP TCP interleaved framing (`$ <ch> <len_be16>`).
    TcpInterleaved,
    /// Unicast UDP RTP on a locally bound UDP port.
    UdpUnicast {
        /// Local bound UDP port advertised to the WFD source.
        local_port: u16,
    },
}

/// Configuration for connecting to a peer's `MiPlay` WFD RTSP server.
#[derive(Debug, Clone)]
pub struct WfdConfig {
    /// Target TCP socket address (`peer_ip:mirror_port`).
    pub server: SocketAddr,
    /// TCP connect & handshake timeout.
    pub connect_timeout: Duration,
    /// Prefer TCP interleaved RTP over UDP unicast (recommended over LAN/NAT).
    pub prefer_tcp_interleaved: bool,
    /// Optional `MiPlay` authentication string sent if negotiated.
    pub auth_key: Option<String>,
    /// Optional `(width, height)` cap advertised in `wfd_video_formats` so
    /// source-side hardware encoders match a pre-configured surface size.
    pub preferred_video_size: Option<(u32, u32)>,
    /// When `true`, emits raw `MP2T` payload bytes via [`WfdEvent::TransportStream`]
    /// for zero-transcode local loopback forwarding (for example, OBS Media Source).
    pub emit_raw_ts: bool,
}

/// Events surfaced during WFD RTSP streaming.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WfdEvent {
    /// RTSP `PLAY` succeeded and media streaming started.
    Playing {
        /// Active RTP transport mode.
        transport: RtpTransport,
        /// Presentation URL negotiated in `wfd_presentation_URL`.
        presentation_url: String,
    },
    /// Server requested or reported encryption parameters (`wfd_encry_key`/`iv`).
    EncryptionParams {
        /// `wfd_type_encryp` value.
        enc_type: String,
    },
    /// Demuxed H.264 or HEVC access unit ready for `VideoToolbox` decoding.
    Video(VideoAccessUnit),
    /// Demuxed audio packet for the host audio output.
    Audio(AudioAccessUnit),
    /// Raw MPEG-2 Transport Stream bytes unwrapped from RTP when `emit_raw_ts` is enabled.
    TransportStream(Vec<u8>),
}

/// Errors returned by the WFD RTSP client.
#[derive(Debug, thiserror::Error)]
pub enum WfdError {
    /// Underlying socket I/O error.
    #[error("WFD RTSP I/O error: {0}")]
    Io(#[from] io::Error),
    /// Remote closed the RTSP TCP control socket cleanly or abruptly.
    #[error("WFD RTSP connection closed by peer")]
    Closed,
    /// Peer returned a non-200 RTSP status or malformed response.
    #[error("WFD RTSP protocol error: {0}")]
    Protocol(String),
    /// Handshake timed out waiting for `PLAY`.
    #[error("WFD RTSP handshake timed out")]
    Timeout,
}

impl WfdError {
    /// Whether reconnecting the RTSP control stream may recover the session.
    ///
    /// Windows surface a peer TCP reset as `WSAECONNRESET` (`ConnectionReset`).
    /// A `HyperOS` mirror session can replace its WFD control connection while
    /// the cast control channel remains alive, so the caller may reconnect to
    /// the same RTSP server without reopening the whole mirror session.
    #[must_use]
    pub fn is_recoverable(&self) -> bool {
        match self {
            Self::Io(error) => matches!(
                error.kind(),
                io::ErrorKind::ConnectionReset
                    | io::ErrorKind::ConnectionAborted
                    | io::ErrorKind::ConnectionRefused
                    | io::ErrorKind::TimedOut
                    | io::ErrorKind::Interrupted
            ),
            Self::Closed | Self::Timeout => true,
            Self::Protocol(_) => false,
        }
    }
}

#[derive(Debug)]
enum RtspMessage {
    Request {
        method: String,
        headers: BTreeMap<String, String>,
        body: String,
    },
    Response {
        status: u16,
        reason: String,
        headers: BTreeMap<String, String>,
        #[cfg(test)]
        body: String,
    },
}

#[derive(Debug)]
enum IncomingItem {
    Rtsp(RtspMessage),
    Interleaved { channel: u8, payload: Vec<u8> },
}

struct RtspReader {
    buf: Vec<u8>,
    read_pos: usize,
}

impl RtspReader {
    fn new() -> Self {
        Self {
            buf: Vec::with_capacity(64 * 1024),
            read_pos: 0,
        }
    }

    fn pending(&self) -> &[u8] {
        &self.buf[self.read_pos..]
    }

    fn consume(&mut self, n: usize) {
        self.read_pos += n;
        if self.read_pos >= self.buf.len() {
            self.buf.clear();
            self.read_pos = 0;
        } else if self.read_pos >= 32 * 1024 {
            self.buf.drain(..self.read_pos);
            self.read_pos = 0;
        }
    }

    fn feed(&mut self, bytes: &[u8]) {
        if self.read_pos > 0 && self.read_pos == self.buf.len() {
            self.buf.clear();
            self.read_pos = 0;
        }
        self.buf.extend_from_slice(bytes);
    }

    fn next_item(&mut self) -> Result<Option<IncomingItem>, WfdError> {
        loop {
            let view = self.pending();
            if view.is_empty() {
                return Ok(None);
            }
            if view[0] == b'$' {
                if view.len() < 4 {
                    return Ok(None);
                }
                let channel = view[1];
                let len = usize::from(u16::from_be_bytes([view[2], view[3]]));
                if view.len() < 4 + len {
                    return Ok(None);
                }
                let payload = view[4..4 + len].to_vec();
                self.consume(4 + len);
                return Ok(Some(IncomingItem::Interleaved { channel, payload }));
            }
            // Trim leading stray CRLFs between messages.
            if view.starts_with(b"\r\n") {
                self.consume(2);
                continue;
            }
            if !looks_like_rtsp_start(view) {
                let head_len = view.len().min(16);
                eprintln!(
                    "<- WFD TCP framing desynced ({} pending bytes): {:02x?}",
                    view.len(),
                    &view[..head_len]
                );
                return Err(WfdError::Closed);
            }
            let Some(hdr_end) = find_header_end(view) else {
                if view.len() > MAX_RTSP_HEADER_BYTES {
                    eprintln!(
                        "<- WFD RTSP header exceeded {MAX_RTSP_HEADER_BYTES} bytes without terminator"
                    );
                    return Err(WfdError::Closed);
                }
                return Ok(None);
            };
            let hdr_text = String::from_utf8_lossy(&view[..hdr_end]).into_owned();
            let mut lines = hdr_text.split("\r\n");
            let first = lines
                .next()
                .ok_or_else(|| WfdError::Protocol("empty RTSP start line".to_owned()))?;
            let mut headers = BTreeMap::new();
            for line in lines {
                if let Some((k, v)) = line.split_once(':') {
                    headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_owned());
                }
            }
            let content_len = headers
                .get("content-length")
                .and_then(|v| v.parse::<usize>().ok())
                .unwrap_or(0);
            let total = hdr_end + 4 + content_len;
            if view.len() < total {
                return Ok(None);
            }
            let body = String::from_utf8_lossy(&view[hdr_end + 4..total]).into_owned();
            self.consume(total);

            if first.starts_with("RTSP/") {
                let mut parts = first.splitn(3, ' ');
                let _ver = parts.next();
                let status = parts
                    .next()
                    .and_then(|s| s.parse::<u16>().ok())
                    .ok_or_else(|| WfdError::Protocol(format!("invalid status line: {first}")))?;
                let reason = parts.next().unwrap_or("").to_owned();
                return Ok(Some(IncomingItem::Rtsp(RtspMessage::Response {
                    status,
                    reason,
                    headers,
                    #[cfg(test)]
                    body,
                })));
            }
            let mut parts = first.split_whitespace();
            let method = parts.next().unwrap_or("").to_owned();
            return Ok(Some(IncomingItem::Rtsp(RtspMessage::Request {
                method,
                headers,
                body,
            })));
        }
    }
}

fn find_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n")
}

/// Checks whether a non-`$` pending buffer can still be the start of a valid
/// RTSP request or response (printable ASCII on the start line, starting with
/// an uppercase letter). Only inspects up to the first CR/LF so a short RTSP
/// response followed immediately by a binary `$` interleaved frame stays valid.
fn looks_like_rtsp_start(view: &[u8]) -> bool {
    let Some(&first) = view.first() else {
        return true;
    };
    if !first.is_ascii_uppercase() {
        return false;
    }
    let line_end = view
        .iter()
        .position(|&b| b == b'\r' || b == b'\n')
        .unwrap_or(view.len())
        .min(32);
    view[..line_end].iter().all(|&b| (0x20..=0x7E).contains(&b))
}

#[cfg(unix)]
fn wait_for_stream_data(
    tcp: &TcpStream,
    udp: &UdpSocket,
    rtcp: Option<&UdpSocket>,
    timeout: Duration,
) -> io::Result<(bool, bool, bool)> {
    use rustix::event::{PollFd, PollFlags, Timespec, poll};
    let ts = Timespec {
        tv_sec: i64::try_from(timeout.as_secs()).unwrap_or(0),
        tv_nsec: i64::from(timeout.subsec_nanos()),
    };
    if let Some(rtcp_sock) = rtcp {
        let mut sockets = [
            PollFd::new(tcp, PollFlags::IN),
            PollFd::new(udp, PollFlags::IN),
            PollFd::new(rtcp_sock, PollFlags::IN),
        ];
        match poll(&mut sockets, Some(&ts)) {
            Ok(_) => Ok((
                !sockets[0].revents().is_empty(),
                !sockets[1].revents().is_empty(),
                !sockets[2].revents().is_empty(),
            )),
            Err(rustix::io::Errno::INTR) => Ok((false, false, false)),
            Err(error) => Err(error.into()),
        }
    } else {
        let mut sockets = [
            PollFd::new(tcp, PollFlags::IN),
            PollFd::new(udp, PollFlags::IN),
        ];
        match poll(&mut sockets, Some(&ts)) {
            // Let the TCP read report EOF or the socket error on HUP/ERR.
            Ok(_) => Ok((
                !sockets[0].revents().is_empty(),
                !sockets[1].revents().is_empty(),
                false,
            )),
            Err(rustix::io::Errno::INTR) => Ok((false, false, false)),
            Err(error) => Err(error.into()),
        }
    }
}

fn configure_recv_buffer(sock: &socket2::SockRef<'_>) -> usize {
    for target in [4 * 1024 * 1024, 2 * 1024 * 1024, 1024 * 1024] {
        if sock.set_recv_buffer_size(target).is_ok() {
            break;
        }
    }
    sock.recv_buffer_size().unwrap_or(0)
}

/// Binds an adjacent `(rtp_port, rtp_port + 1)` UDP socket pair (preferring an
/// even RTP port per RFC 3550 / `MiPlay` `RTPSink::init`). Falls back to a lone
/// RTP socket if no adjacent pair is available.
fn bind_rtp_rtcp_pair() -> io::Result<(UdpSocket, Option<UdpSocket>)> {
    let any_ip = IpAddr::V4(Ipv4Addr::UNSPECIFIED);
    for _ in 0..32 {
        let probe = UdpSocket::bind(SocketAddr::new(any_ip, 0))?;
        let port = probe.local_addr()?.port();
        if port % 2 == 0 {
            if let Some(rtcp_port) = port.checked_add(1)
                && let Ok(rtcp) = UdpSocket::bind(SocketAddr::new(any_ip, rtcp_port))
            {
                return Ok((probe, Some(rtcp)));
            }
        } else if port > 1 {
            let even_port = port - 1;
            if let Ok(rtp) = UdpSocket::bind(SocketAddr::new(any_ip, even_port)) {
                return Ok((rtp, Some(probe)));
            }
        }
    }
    Ok((UdpSocket::bind(SocketAddr::new(any_ip, 0))?, None))
}

/// Builds a 16-byte RFC 4585 RTCP Generic NACK (`PT=205, FMT=1`) matching
/// `MiPlay` `RTPSink::onPacketLost` and `RTPSender::parseTSFB`.
#[must_use]
fn build_rtcp_nack(media_ssrc: u32, pid: u16, blp: u16) -> [u8; 16] {
    let mut pkt = [0_u8; 16];
    pkt[0..8].copy_from_slice(&[0x81, 0xcd, 0x00, 0x03, 0xde, 0xad, 0xbe, 0xef]);
    pkt[8..12].copy_from_slice(&media_ssrc.to_be_bytes());
    pkt[12..14].copy_from_slice(&pid.to_be_bytes());
    pkt[14..16].copy_from_slice(&blp.to_be_bytes());
    pkt
}

/// Parses an RFC 3550 RTCP Sender Report (`PT=200`) and returns
/// `(sender_ssrc, lsr_mid32)` for use in subsequent Receiver Reports.
#[must_use]
fn parse_rtcp_sr(packet: &[u8]) -> Option<(u32, u32)> {
    if packet.len() < 20 || (packet[0] >> 6) != 2 || packet[1] != 200 {
        return None;
    }
    let ssrc = u32::from_be_bytes([packet[4], packet[5], packet[6], packet[7]]);
    // Middle 32 bits of the 64-bit NTP timestamp (bytes 10..14).
    let lsr = u32::from_be_bytes([packet[10], packet[11], packet[12], packet[13]]);
    Some((ssrc, lsr))
}

/// Builds a 32-byte RFC 3550 RTCP Receiver Report (`PT=201`, 1 report block).
#[must_use]
fn build_rtcp_rr(sender_ssrc: u32, report_block: [u8; 24]) -> [u8; 32] {
    let mut pkt = [0_u8; 32];
    pkt[0..4].copy_from_slice(&[0x81, 0xc9, 0x00, 0x07]);
    pkt[4..8].copy_from_slice(&sender_ssrc.to_be_bytes());
    pkt[8..32].copy_from_slice(&report_block);
    pkt
}

fn idr_retry_delay(retry_count: u32) -> Duration {
    match retry_count {
        0 => Duration::from_millis(700),
        1 => Duration::from_millis(1_200),
        _ => Duration::from_millis(2_000),
    }
}

fn should_send_stall_idr(
    silent_for: Duration,
    nudges_sent: u8,
    last_nudge: Option<Instant>,
    now: Instant,
) -> bool {
    nudges_sent < VIDEO_STALL_MAX_IDR_NUDGES
        && silent_for >= VIDEO_STALL_IDR_INTERVAL
        && last_nudge.is_none_or(|at| now.saturating_duration_since(at) >= VIDEO_STALL_IDR_INTERVAL)
}

fn should_timeout_unanswered_rtsp(unanswered_since: Option<Instant>, now: Instant) -> bool {
    unanswered_since
        .is_some_and(|since| now.saturating_duration_since(since) >= RTSP_CONTROL_RESPONSE_TIMEOUT)
}

fn compute_dlsr(elapsed: Duration) -> u32 {
    let units = (elapsed.as_nanos().saturating_mul(65_536)) / 1_000_000_000;
    u32::try_from(units.min(u128::from(u32::MAX))).unwrap_or(u32::MAX)
}

/// Runs a blocking WFD RTSP/1.0 mirror receiver loop until `stop` becomes `true` or the
/// peer closes the stream.
pub fn run_wfd_client(
    config: &WfdConfig,
    stop: &AtomicBool,
    on_event: impl FnMut(WfdEvent),
) -> Result<(), WfdError> {
    run_wfd_client_with_refresh(config, stop, &AtomicBool::new(false), on_event)
}

/// Runs the receiver and consumes a keyframe request when `refresh` is set.
#[allow(clippy::too_many_lines)]
pub fn run_wfd_client_with_refresh(
    config: &WfdConfig,
    stop: &AtomicBool,
    refresh: &AtomicBool,
    mut on_event: impl FnMut(WfdEvent),
) -> Result<(), WfdError> {
    let mut tcp = TcpStream::connect_timeout(&config.server, config.connect_timeout)?;
    tcp.set_read_timeout(Some(READ_SLICE))?;
    let _ = tcp.set_write_timeout(Some(Duration::from_secs(3)));
    tcp.set_nodelay(true)?;
    let _ = configure_recv_buffer(&socket2::SockRef::from(&tcp));

    let (udp_sock, rtcp_sock) = bind_rtp_rtcp_pair()?;
    udp_sock.set_nonblocking(true)?;
    if let Some(rtcp) = &rtcp_sock {
        let _ = rtcp.set_nonblocking(true);
    }
    // Absorb keyframe bursts while the previous frame is handed to the decoder.
    let udp_rcvbuf = configure_recv_buffer(&socket2::SockRef::from(&udp_sock));
    let udp_port = udp_sock.local_addr()?.port();
    let rtcp_port = rtcp_sock
        .as_ref()
        .and_then(|sock| sock.local_addr().ok())
        .map(|addr| addr.port());

    let mut active_transport = if config.prefer_tcp_interleaved {
        RtpTransport::TcpInterleaved
    } else {
        RtpTransport::UdpUnicast {
            local_port: udp_port,
        }
    };

    let mut reader = RtspReader::new();
    let mut demux = TsDemuxer::new();
    let mut rtp_reorder = RtpReorderBuffer::new();
    let mut awaiting_keyframe = false;
    let mut last_idr_request: Option<Instant> = None;
    let mut idr_retry_count = 0_u32;
    let mut next_cseq = 1_u32;
    let mut session_id: Option<String> = None;
    let mut server_media_port: Option<u16> = None;
    let mut server_control_port: Option<u16> = None;
    let mut presentation_url = format!("rtsp://{}/wfd1.0/streamid=0", config.server.ip());
    let mut m2_sent = false;
    let mut setup_sent = false;
    let mut play_sent = false;
    let mut playing = false;
    let mut pending_method: Option<String> = None;
    let mut first_frame_logged = false;
    let mut first_audio_logged = false;
    let mut tcp_media_logged = false;
    let mut udp_media_logged = false;
    let mut non_rtsp_logged = false;
    #[cfg(not(unix))]
    let mut tcp_nonblocking = false;
    let mut last_sr: Option<(u32, Instant)> = None;
    let mut last_rr_sent = Instant::now();
    let mut last_m16_sent = Instant::now();
    let mut last_video_at = Instant::now();
    let mut last_stall_idr_at: Option<Instant> = None;
    let mut stall_idr_nudges: u8 = 0;
    let mut unanswered_rtsp_since: Option<Instant> = None;
    let mut last_stats_log = Instant::now();
    let mut nacks_sent = 0_u64;
    let mut idrs_sent = 0_u64;
    let mut tcp_media_packets = 0_u64;

    let started = Instant::now();
    let mut tmp = vec![0_u8; 64 * 1024];
    let mut udp_buf = vec![0_u8; 64 * 1024];
    let mut rtcp_buf = [0_u8; 2048];

    // Wait up to 300ms for source-initiated M1 OPTIONS; if silent, proactively send OPTIONS.
    let m2_fallback_at = started + Duration::from_millis(300);

    while !stop.load(Ordering::Relaxed) {
        let now = Instant::now();
        if !playing && started.elapsed() > config.connect_timeout + Duration::from_secs(15) {
            return Err(WfdError::Timeout);
        }
        if playing && let Some(sess) = session_id.as_deref() {
            let manual = refresh.swap(false, Ordering::Relaxed);
            if demux.take_video_gap() {
                awaiting_keyframe = true;
            }
            let retry_due = awaiting_keyframe
                && last_idr_request.is_none_or(|at| {
                    now.saturating_duration_since(at) >= idr_retry_delay(idr_retry_count)
                });
            if manual || retry_due {
                if !manual {
                    if idr_retry_count == 0 {
                        eprintln!("<- WFD video continuity gap, requesting IDR");
                    } else {
                        eprintln!(
                            "<- WFD still awaiting IDR (attempt {}), re-requesting",
                            idr_retry_count + 1
                        );
                    }
                    idr_retry_count = idr_retry_count.saturating_add(1);
                }
                last_idr_request = Some(now);
                idrs_sent += 1;
                match send_idr_request(&mut tcp, &presentation_url, take_cseq(&mut next_cseq), sess)
                {
                    Ok(()) => {
                        unanswered_rtsp_since.get_or_insert(now);
                    }
                    Err(err)
                        if !matches!(err.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) =>
                    {
                        return Err(err.into());
                    }
                    Err(_) => {}
                }
            }
            if now.saturating_duration_since(last_m16_sent) >= M16_KEEPALIVE_INTERVAL {
                last_m16_sent = now;
                match send_m16_keepalive(&mut tcp, take_cseq(&mut next_cseq), sess) {
                    Ok(()) => {
                        unanswered_rtsp_since.get_or_insert(now);
                    }
                    Err(err)
                        if !matches!(err.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) =>
                    {
                        return Err(err.into());
                    }
                    Err(_) => {}
                }
            }
            if should_timeout_unanswered_rtsp(unanswered_rtsp_since, now) {
                let waited = unanswered_rtsp_since
                    .map_or(0, |since| now.saturating_duration_since(since).as_secs());
                eprintln!("<- WFD RTSP control unresponsive for {waited}s, reconnecting");
                return Err(WfdError::Timeout);
            }
            let silent_for = now.saturating_duration_since(last_video_at);
            if should_send_stall_idr(silent_for, stall_idr_nudges, last_stall_idr_at, now) {
                last_stall_idr_at = Some(now);
                stall_idr_nudges = stall_idr_nudges.saturating_add(1);
                last_idr_request = Some(now);
                idrs_sent += 1;
                eprintln!(
                    "<- WFD video stalled for {}s, requesting IDR ({}/{})",
                    silent_for.as_secs(),
                    stall_idr_nudges,
                    VIDEO_STALL_MAX_IDR_NUDGES
                );
                match send_idr_request(&mut tcp, &presentation_url, take_cseq(&mut next_cseq), sess)
                {
                    Ok(()) => {
                        unanswered_rtsp_since.get_or_insert(now);
                    }
                    Err(err)
                        if !matches!(err.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) =>
                    {
                        return Err(err.into());
                    }
                    Err(_) => {}
                }
            }
            if matches!(active_transport, RtpTransport::UdpUnicast { .. })
                && let (Some(rtcp), Some(rtcp_dst_port)) = (&rtcp_sock, server_control_port)
            {
                let rtcp_dst = SocketAddr::new(config.server.ip(), rtcp_dst_port);
                let media_ssrc = rtp_reorder.last_ssrc().unwrap_or(MIPLAY_DEFAULT_SSRC);
                for (pid, blp) in rtp_reorder.collect_nacks(now) {
                    let pkt = build_rtcp_nack(media_ssrc, pid, blp);
                    if rtcp.send_to(&pkt, rtcp_dst).is_ok() {
                        nacks_sent += 1;
                    }
                }
                if now.saturating_duration_since(last_rr_sent) >= RTCP_RR_INTERVAL {
                    last_rr_sent = now;
                    let (lsr, dlsr) = last_sr.map_or((0, 0), |(sr_lsr, sr_at)| {
                        (sr_lsr, compute_dlsr(now.saturating_duration_since(sr_at)))
                    });
                    if let Some(block) = rtp_reorder.build_rr_report_block(lsr, dlsr) {
                        let rr = build_rtcp_rr(MIPLAY_DEFAULT_SSRC, block);
                        let _ = rtcp.send_to(&rr, rtcp_dst);
                    }
                }
            }
            if now.saturating_duration_since(last_stats_log) >= STATS_LOG_INTERVAL {
                last_stats_log = now;
                let rtp_stats = rtp_reorder.take_stats();
                let ts_stats = demux.take_stats();
                let nacks = std::mem::take(&mut nacks_sent);
                let idrs = std::mem::take(&mut idrs_sent);
                let tcp_pkts = std::mem::take(&mut tcp_media_packets);
                if rtp_stats.reordered > 0
                    || rtp_stats.lost_packets > 0
                    || ts_stats.video_cc_gaps > 0
                    || nacks > 0
                    || idrs > 0
                {
                    eprintln!(
                        "<- WFD link stats (10s): pkts={} reordered={} nack={} lost={} max_jump={} cc_gap={} idr={}",
                        rtp_stats.packets.saturating_add(tcp_pkts),
                        rtp_stats.reordered,
                        nacks,
                        rtp_stats.lost_packets,
                        rtp_stats.max_jump,
                        ts_stats.video_cc_gaps,
                        idrs
                    );
                }
            }
        }

        if !m2_sent && Instant::now() >= m2_fallback_at {
            let cseq = take_cseq(&mut next_cseq);
            send_request(
                &mut tcp,
                "OPTIONS",
                "*",
                cseq,
                &[
                    ("Require", "org.wfa.wfd1.0"),
                    ("lib_version", "miplaycast_os4_release1.2 4.0.6101515"),
                ],
                "",
            )?;
            pending_method = Some("OPTIONS".to_owned());
            m2_sent = true;
        }

        let poll_timeout = if rtp_reorder.has_pending() {
            Duration::from_millis(2)
        } else {
            READ_SLICE
        };
        #[cfg(unix)]
        let (tcp_ready, udp_ready, rtcp_ready) =
            wait_for_stream_data(&tcp, &udp_sock, rtcp_sock.as_ref(), poll_timeout)?;
        #[cfg(not(unix))]
        let (tcp_ready, udp_ready, rtcp_ready) = {
            if playing
                && !tcp_nonblocking
                && matches!(active_transport, RtpTransport::UdpUnicast { .. })
                && tcp.set_nonblocking(true).is_ok()
            {
                tcp_nonblocking = true;
            }
            (true, true, rtcp_sock.is_some())
        };
        let mut got_any_io = false;
        if tcp_ready {
            match tcp.read(&mut tmp) {
                Ok(0) => {
                    if let Some(tail) = demux.flush() {
                        on_event(WfdEvent::Video(tail));
                    }
                    if stop.load(Ordering::Relaxed) {
                        return Ok(());
                    }
                    return Err(WfdError::Closed);
                }
                Ok(n) => {
                    got_any_io = true;
                    reader.feed(&tmp[..n]);
                }
                Err(err) if matches!(err.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
                Err(err) => return Err(err.into()),
            }
        }
        if rtcp_ready && let Some(rtcp) = &rtcp_sock {
            for _ in 0..16 {
                match rtcp.recv_from(&mut rtcp_buf) {
                    Ok((len, _)) if len > 0 => {
                        got_any_io = true;
                        if let Some((_ssrc, lsr)) = parse_rtcp_sr(&rtcp_buf[..len]) {
                            last_sr = Some((lsr, Instant::now()));
                        }
                    }
                    Ok(_) | Err(_) => break,
                }
            }
        }

        while let Some(item) = reader.next_item()? {
            match item {
                IncomingItem::Interleaved { channel, payload } => {
                    if !tcp_media_logged {
                        tcp_media_logged = true;
                        let head_len = payload.len().min(16);
                        eprintln!(
                            "<- WFD TCP interleaved ch={channel} len={} head={:02x?}",
                            payload.len(),
                            &payload[..head_len]
                        );
                    }
                    if channel == 0 {
                        unanswered_rtsp_since = None;
                        tcp_media_packets = tcp_media_packets.saturating_add(1);
                        if config.emit_raw_ts {
                            let ts = parse_rtp_packet(&payload)
                                .map_or(payload.as_slice(), |rtp| rtp.payload);
                            if !ts.is_empty() {
                                on_event(WfdEvent::TransportStream(ts.to_vec()));
                            }
                        }
                        let emitted = emit_media(
                            demux.push_media_packet(&payload),
                            &mut first_frame_logged,
                            &mut first_audio_logged,
                            &mut on_event,
                        );
                        if emitted.saw_video {
                            last_video_at = Instant::now();
                            last_stall_idr_at = None;
                            stall_idr_nudges = 0;
                        }
                        if emitted.saw_keyframe {
                            awaiting_keyframe = false;
                            idr_retry_count = 0;
                        }
                    }
                }
                IncomingItem::Rtsp(RtspMessage::Request {
                    method,
                    headers,
                    body,
                    ..
                }) => {
                    unanswered_rtsp_since = None;
                    if method == "OPTIONS" {
                        eprintln!("<- WFD server OPTIONS headers={headers:?}");
                    } else if method == "SET_PARAMETER" {
                        eprintln!(
                            "<- WFD server SET_PARAMETER: {}",
                            body.trim().replace("\r\n", " | ")
                        );
                    }
                    let req_cseq = headers
                        .get("cseq")
                        .cloned()
                        .unwrap_or_else(|| "1".to_owned());
                    let resp_body = handle_server_request(
                        &method,
                        &body,
                        &mut active_transport,
                        udp_port,
                        config.preferred_video_size,
                        &mut presentation_url,
                        &mut on_event,
                    );
                    send_ok_response(
                        &mut tcp,
                        &req_cseq,
                        &resp_body.extra_headers,
                        &resp_body.body,
                    )?;

                    if method == "OPTIONS" && !m2_sent {
                        let cseq = take_cseq(&mut next_cseq);
                        send_request(
                            &mut tcp,
                            "OPTIONS",
                            "*",
                            cseq,
                            &[
                                ("Require", "org.wfa.wfd1.0"),
                                ("lib_version", "miplaycast_os4_release1.2 4.0.6101515"),
                            ],
                            "",
                        )?;
                        pending_method = Some("OPTIONS".to_owned());
                        m2_sent = true;
                    } else if method == "SET_PARAMETER"
                        && body.contains("wfd_trigger_method: SETUP")
                        && !setup_sent
                    {
                        send_setup(
                            &mut tcp,
                            &presentation_url,
                            take_cseq(&mut next_cseq),
                            active_transport,
                        )?;
                        pending_method = Some("SETUP".to_owned());
                        setup_sent = true;
                    } else if method == "SET_PARAMETER"
                        && body.contains("wfd_trigger_method: TEARDOWN")
                    {
                        return Ok(());
                    }
                }
                IncomingItem::Rtsp(RtspMessage::Response {
                    status,
                    reason,
                    headers,
                    ..
                }) => {
                    unanswered_rtsp_since = None;
                    // Keyframe requests are advisory and do not participate in the handshake.
                    let Some(method) = pending_method.take() else {
                        continue;
                    };
                    if status == 461
                        && method == "SETUP"
                        && matches!(active_transport, RtpTransport::TcpInterleaved)
                    {
                        // Server rejected TCP interleaved; retry SETUP with UDP unicast.
                        active_transport = RtpTransport::UdpUnicast {
                            local_port: udp_port,
                        };
                        send_setup(
                            &mut tcp,
                            &presentation_url,
                            take_cseq(&mut next_cseq),
                            active_transport,
                        )?;
                        pending_method = Some("SETUP".to_owned());
                        continue;
                    }
                    if status >= 300 {
                        return Err(WfdError::Protocol(format!(
                            "RTSP {method:?} failed: {status} {reason}"
                        )));
                    }
                    if let Some(sess) = headers.get("session") {
                        let clean = sess.split(';').next().unwrap_or(sess).trim().to_owned();
                        if !clean.is_empty() {
                            session_id = Some(clean);
                        }
                    }
                    if let Some(tr) = headers.get("transport") {
                        if tr.contains("UDP") {
                            active_transport = RtpTransport::UdpUnicast {
                                local_port: udp_port,
                            };
                        }
                        if let Some((rtp_p, rtcp_p)) = parse_server_rtp_ports(tr) {
                            server_media_port = Some(rtp_p);
                            server_control_port = Some(rtcp_p);
                        }
                    }
                    if method == "SETUP" && !play_sent {
                        eprintln!(
                            "<- WFD SETUP {status} transport={:?} session={:?} local_rtcp={rtcp_port:?}",
                            headers.get("transport"),
                            headers.get("session")
                        );
                        if matches!(active_transport, RtpTransport::UdpUnicast { .. }) {
                            if let Some(p) = server_media_port {
                                let _ = udp_sock.send_to(
                                    &[0x80, 0x21, 0x00, 0x00],
                                    SocketAddr::new(config.server.ip(), p),
                                );
                            }
                            if let (Some(rtcp), Some(p)) = (&rtcp_sock, server_control_port) {
                                let _ = rtcp.send_to(
                                    &[0x80, 0xc9, 0x00, 0x01, 0xde, 0xad, 0xbe, 0xef],
                                    SocketAddr::new(config.server.ip(), p),
                                );
                            }
                        }
                        let sess = session_id.clone().unwrap_or_else(|| "0".to_owned());
                        let cseq = take_cseq(&mut next_cseq);
                        send_request(
                            &mut tcp,
                            "PLAY",
                            &presentation_url,
                            cseq,
                            &[("Session", &sess)],
                            "",
                        )?;
                        pending_method = Some("PLAY".to_owned());
                        play_sent = true;
                    } else if method == "PLAY" {
                        eprintln!("<- WFD PLAY {status} (udp_rcvbuf={udp_rcvbuf}B)");
                        if matches!(active_transport, RtpTransport::UdpUnicast { .. }) {
                            if let Some(p) = server_media_port {
                                let _ = udp_sock.send_to(
                                    &[0x80, 0x21, 0x00, 0x00],
                                    SocketAddr::new(config.server.ip(), p),
                                );
                            }
                            if let (Some(rtcp), Some(p)) = (&rtcp_sock, server_control_port) {
                                let _ = rtcp.send_to(
                                    &[0x80, 0xc9, 0x00, 0x01, 0xde, 0xad, 0xbe, 0xef],
                                    SocketAddr::new(config.server.ip(), p),
                                );
                            }
                        }
                        playing = true;
                        let play_now = Instant::now();
                        last_m16_sent = play_now;
                        last_rr_sent = play_now;
                        last_video_at = play_now;
                        last_stall_idr_at = None;
                        stall_idr_nudges = 0;
                        unanswered_rtsp_since = None;
                        on_event(WfdEvent::Playing {
                            transport: active_transport,
                            presentation_url: presentation_url.clone(),
                        });
                        if let Some(sess) = session_id.as_deref() {
                            let cseq = take_cseq(&mut next_cseq);
                            let _ = send_idr_request(&mut tcp, &presentation_url, cseq, sess);
                        }
                    }
                }
            }
        }

        let pending = reader.pending();
        if playing
            && !non_rtsp_logged
            && pending.len() >= 32
            && pending[0] != b'$'
            && !pending.starts_with(b"RTSP/")
            && !pending.starts_with(b"SET_PARAMETER")
            && !pending.starts_with(b"GET_PARAMETER")
            && !pending.starts_with(b"OPTIONS")
        {
            non_rtsp_logged = true;
            let head_len = pending.len().min(16);
            eprintln!(
                "<- WFD non-$ TCP buffer ({} bytes): {:02x?}",
                pending.len(),
                &pending[..head_len]
            );
        }

        let mut forward_ordered = |packets: Vec<Vec<u8>>, lost_count: u16| {
            if lost_count > 0 {
                demux.notify_rtp_loss(lost_count);
            }
            for ordered in packets {
                if config.emit_raw_ts {
                    let ts =
                        parse_rtp_packet(&ordered).map_or(ordered.as_slice(), |rtp| rtp.payload);
                    if !ts.is_empty() {
                        on_event(WfdEvent::TransportStream(ts.to_vec()));
                    }
                }
                let emitted = emit_media(
                    demux.push_media_packet(&ordered),
                    &mut first_frame_logged,
                    &mut first_audio_logged,
                    &mut on_event,
                );
                unanswered_rtsp_since = None;
                if emitted.saw_video {
                    last_video_at = Instant::now();
                    last_stall_idr_at = None;
                    stall_idr_nudges = 0;
                }
                if emitted.saw_keyframe {
                    awaiting_keyframe = false;
                    idr_retry_count = 0;
                }
            }
        };

        if !udp_ready {
            let expired = rtp_reorder.drain_expired(Instant::now());
            let lost = rtp_reorder.take_lost_count();
            forward_ordered(expired, lost);
            continue;
        }
        // Bound the drain so a burst of RTP cannot starve RTSP control or teardown.
        let mut udp_packets = 0_usize;
        for _ in 0..256 {
            match udp_sock.recv_from(&mut udp_buf) {
                Ok((len, from)) if len > 0 => {
                    got_any_io = true;
                    udp_packets += 1;
                    if !udp_media_logged {
                        udp_media_logged = true;
                        let head_len = len.min(16);
                        eprintln!(
                            "<- WFD UDP packet from {from} len={len} head={:02x?}",
                            &udp_buf[..head_len]
                        );
                    }
                    let ready = rtp_reorder.push(&udp_buf[..len], Instant::now());
                    let lost = rtp_reorder.take_lost_count();
                    forward_ordered(ready, lost);
                }
                Ok(_) | Err(_) => break,
            }
        }
        let expired = rtp_reorder.drain_expired(Instant::now());
        let lost = rtp_reorder.take_lost_count();
        forward_ordered(expired, lost);

        #[cfg(not(unix))]
        if !got_any_io && udp_packets == 0 && tcp_nonblocking {
            // Kernel-level timed wait on UDP so Windows wakes immediately on the
            // next RTP packet without burning CPU or stalling in `tcp.read()`.
            if udp_sock.set_nonblocking(false).is_ok() {
                let _ = udp_sock.set_read_timeout(Some(poll_timeout));
                if let Ok((len, from)) = udp_sock.recv_from(&mut udp_buf)
                    && len > 0
                {
                    if !udp_media_logged {
                        udp_media_logged = true;
                        let head_len = len.min(16);
                        eprintln!(
                            "<- WFD UDP packet from {from} len={len} head={:02x?}",
                            &udp_buf[..head_len]
                        );
                    }
                    let ready = rtp_reorder.push(&udp_buf[..len], Instant::now());
                    let lost = rtp_reorder.take_lost_count();
                    forward_ordered(ready, lost);
                }
                let _ = udp_sock.set_nonblocking(true);
            }
        }
        #[cfg(unix)]
        let _ = (got_any_io, udp_packets);
    }

    #[cfg(not(unix))]
    if tcp_nonblocking {
        let _ = tcp.set_nonblocking(false);
        let _ = tcp.set_read_timeout(Some(READ_SLICE));
    }

    if let Some(sess) = session_id {
        let cseq = take_cseq(&mut next_cseq);
        if send_request(
            &mut tcp,
            "TEARDOWN",
            &presentation_url,
            cseq,
            &[("Session", &sess)],
            "",
        )
        .is_ok()
        {
            let teardown_deadline = Instant::now() + Duration::from_millis(500);
            'teardown: while Instant::now() < teardown_deadline {
                match tcp.read(&mut tmp) {
                    Ok(0) => break,
                    Ok(n) => {
                        reader.feed(&tmp[..n]);
                        while let Ok(Some(item)) = reader.next_item() {
                            if let IncomingItem::Rtsp(RtspMessage::Response { .. }) = item {
                                break 'teardown;
                            }
                        }
                    }
                    Err(err)
                        if matches!(err.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) =>
                    {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    Err(_) => break,
                }
            }
        }
        let _ = tcp.shutdown(std::net::Shutdown::Write);
    }
    Ok(())
}

struct EmittedMedia {
    saw_video: bool,
    saw_keyframe: bool,
}

fn emit_media(
    units: Vec<MediaAccessUnit>,
    first_frame_logged: &mut bool,
    first_audio_logged: &mut bool,
    on_event: &mut impl FnMut(WfdEvent),
) -> EmittedMedia {
    let mut saw_video = false;
    let mut saw_keyframe = false;
    for unit in units {
        match unit {
            MediaAccessUnit::Video(au) => {
                saw_video = true;
                if au.is_keyframe {
                    saw_keyframe = true;
                }
                if !*first_frame_logged {
                    *first_frame_logged = true;
                    eprintln!(
                        "<- WFD first frame {:?} key={} bytes={}",
                        au.codec,
                        au.is_keyframe,
                        au.annex_b.len()
                    );
                }
                on_event(WfdEvent::Video(au));
            }
            MediaAccessUnit::Audio(au) => {
                if !*first_audio_logged {
                    *first_audio_logged = true;
                    eprintln!(
                        "<- WFD first audio {:?} {} Hz, {} channels",
                        au.codec, au.sample_rate, au.channels
                    );
                }
                on_event(WfdEvent::Audio(au));
            }
        }
    }
    EmittedMedia {
        saw_video,
        saw_keyframe,
    }
}

fn send_idr_request(tcp: &mut TcpStream, url: &str, cseq: u32, session: &str) -> io::Result<()> {
    send_request(
        tcp,
        "SET_PARAMETER",
        url,
        cseq,
        &[("Session", session), ("Content-Type", "text/parameters")],
        "wfd_idr_request\r\n",
    )
}

fn send_m16_keepalive(tcp: &mut TcpStream, cseq: u32, session: &str) -> io::Result<()> {
    send_request(
        tcp,
        "GET_PARAMETER",
        "rtsp://localhost/wfd1.0",
        cseq,
        &[("Session", session)],
        "",
    )
}

struct ServerReply {
    extra_headers: Vec<(&'static str, &'static str)>,
    body: String,
}

fn handle_server_request(
    method: &str,
    body: &str,
    transport: &mut RtpTransport,
    udp_port: u16,
    preferred_video_size: Option<(u32, u32)>,
    presentation_url: &mut String,
    on_event: &mut impl FnMut(WfdEvent),
) -> ServerReply {
    match method {
        "OPTIONS" => ServerReply {
            extra_headers: vec![("Public", "org.wfa.wfd1.0, GET_PARAMETER, SET_PARAMETER")],
            body: String::new(),
        },
        "GET_PARAMETER" => {
            if body.trim().is_empty() {
                return ServerReply {
                    extra_headers: Vec::new(),
                    body: String::new(),
                };
            }
            let reply =
                format_get_parameter_reply(body, *transport, udp_port, preferred_video_size);
            ServerReply {
                extra_headers: vec![("Content-Type", "text/parameters")],
                body: reply,
            }
        }
        "SET_PARAMETER" => {
            for line in body.lines().map(str::trim) {
                if let Some(rest) = line.strip_prefix("wfd_presentation_URL:") {
                    let first_url = rest.split_whitespace().next().unwrap_or("").trim();
                    if first_url.starts_with("rtsp://") {
                        presentation_url.clear();
                        presentation_url.push_str(first_url);
                    }
                } else if let Some(rest) = line.strip_prefix("wfd_client_rtp_ports:") {
                    if rest.contains("UDP") && !rest.contains("TCP") {
                        *transport = RtpTransport::UdpUnicast {
                            local_port: udp_port,
                        };
                    }
                } else if let Some(rest) = line.strip_prefix("wfd_type_encryp:") {
                    on_event(WfdEvent::EncryptionParams {
                        enc_type: rest.trim().to_owned(),
                    });
                }
            }
            ServerReply {
                extra_headers: vec![("Content-Type", "text/parameters")],
                body: String::new(),
            }
        }
        _ => ServerReply {
            extra_headers: Vec::new(),
            body: String::new(),
        },
    }
}

/// Formats the WFD 1.0 `wfd_video_formats` line using the exact 64-character
/// fixed-width layout expected by `MiPlay`'s `VideoFormats::parseFormatSpec`
/// (`"%02x 00 %02x %02x %08x %08x %08x 00 0000 0000 00 none none"`, with the
/// H.264/HEVC codec descriptor starting at fixed byte offset 6).
fn video_formats_line(preferred_video_size: Option<(u32, u32)>) -> &'static str {
    match preferred_video_size {
        Some((w, h)) if w <= 640 && h <= 480 => {
            "wfd_video_formats: 40 00 02 10 00000001 00000000 00000000 00 0000 0000 00 none none\r\n"
        }
        Some((w, h)) if w <= 1280 && h <= 720 => {
            "wfd_video_formats: 40 00 02 10 00000060 00000000 00000000 00 0000 0000 00 none none\r\n"
        }
        Some((w, h)) if w <= 1920 && h <= 1080 => {
            "wfd_video_formats: 40 00 02 10 00000180 00000000 00000000 00 0000 0000 00 none none\r\n"
        }
        _ => {
            "wfd_video_formats: 40 00 02 10 000001ff 00000000 00000000 00 0000 0000 00 none none\r\n"
        }
    }
}

fn format_get_parameter_reply(
    body: &str,
    transport: RtpTransport,
    udp_port: u16,
    preferred_video_size: Option<(u32, u32)>,
) -> String {
    let rtp_line = match transport {
        RtpTransport::TcpInterleaved => {
            "wfd_client_rtp_ports: RTP/AVP/TCP;interleaved mode=play\r\n".to_owned()
        }
        RtpTransport::UdpUnicast { local_port } => {
            format!("wfd_client_rtp_ports: RTP/AVP/UDP;unicast {local_port} 0 mode=play\r\n")
        }
    };
    let mut reply = String::new();
    for req_line in body.lines().map(str::trim).filter(|l| !l.is_empty()) {
        match req_line {
            "wfd_video_formats" => reply.push_str(video_formats_line(preferred_video_size)),
            "wfd_video_enctype" => reply.push_str("wfd_video_enctype: 1 1\r\n"),
            "wfd_video_gamuttype" => reply.push_str("wfd_video_gamuttype: 0 0\r\n"),
            "wfd_slice_codec" => reply.push_str("wfd_slice_codec: none\r\n"),
            "wfd_micc_options_v2" => reply.push_str("wfd_micc_options_v2: none\r\n"),
            "wfd_video_bitrate" => reply.push_str("wfd_video_bitrate: 8000000\r\n"),
            "wfd_current_video_info" => {
                reply.push_str("wfd_current_video_info: -1 -1 -1 -1\r\n");
            }
            "wfd_audio_codecs" => {
                reply.push_str("wfd_audio_codecs: AAC 00000001 00, LPCM 00000002 00\r\n");
            }
            // The v2 masks are ordered LPCM, AAC, AAC-ELD, MIHC, Opus. AAC mode 1 is 48 kHz stereo.
            "wfd_audio_codecs_v2" => reply.push_str("wfd_audio_codecs_v2: 0 2 0 0 0\r\n"),
            "wfd_3d_video_formats" => reply.push_str("wfd_3d_video_formats: none\r\n"),
            "wfd_content_protection" => reply.push_str("wfd_content_protection: none\r\n"),
            "wfd_content_SP_protection" => {
                reply.push_str("wfd_content_SP_protection: 0 0 0 0 0 0 0 0\r\n");
            }
            "wfd_display_edid" => reply.push_str("wfd_display_edid: none\r\n"),
            "wfd_coupled_sink" => reply.push_str("wfd_coupled_sink: 00 none\r\n"),
            "wfd_client_rtp_ports" => reply.push_str(&rtp_line),
            "wfd_tcp_enable" => {
                if matches!(transport, RtpTransport::TcpInterleaved) {
                    reply.push_str("wfd_tcp_enable: 1\r\n");
                }
            }
            "miplay_support_image" => reply.push_str("miplay_support_image: none\r\n"),
            "device_info" => reply.push_str("device_info: -1 -1 -1 -1 -1 -1 -1\r\n"),
            // Do not advertise proprietary KCP-auth / RTPExtenInfo / MiCC flags we do not implement.
            "wfd_buffer_capabity" => reply.push_str("wfd_buffer_capabity: 0\r\n"),
            "wfd_uibc_capability" => reply.push_str("wfd_uibc_capability: none\r\n"),
            "wfd_standby_resume_capability" => {
                reply.push_str("wfd_standby_resume_capability: supported\r\n");
            }
            "wfd_idr_request_capability" => reply.push_str("wfd_idr_request_capability: 1\r\n"),
            "wfd_connector_type" => reply.push_str("wfd_connector_type: 07\r\n"),
            "wfd_mirror_control_enable" => {
                reply.push_str("wfd_mirror_control_enable:enable\r\n");
            }
            "wfd_support_secure_win" => reply.push_str("wfd_support_secure_win:enable\r\n"),
            _ => {}
        }
    }
    if reply.is_empty() && body.contains("wfd_client_rtp_ports") {
        reply = format!("wfd_client_rtp_ports: RTP/AVP/UDP;unicast {udp_port} 0 mode=play\r\n");
    }
    reply
}

fn send_setup(
    tcp: &mut TcpStream,
    presentation_url: &str,
    cseq: u32,
    transport: RtpTransport,
) -> io::Result<()> {
    let transport_header = match transport {
        RtpTransport::TcpInterleaved => "RTP/AVP/TCP;interleaved=0-1".to_owned(),
        RtpTransport::UdpUnicast { local_port } => {
            format!(
                "RTP/AVP/UDP;unicast;client_port={local_port}-{}",
                local_port + 1
            )
        }
    };
    send_request(
        tcp,
        "SETUP",
        presentation_url,
        cseq,
        &[("Transport", &transport_header)],
        "",
    )
}

fn parse_server_rtp_ports(transport: &str) -> Option<(u16, u16)> {
    for part in transport.split(';') {
        let trimmed = part.trim();
        if let Some(val) = trimmed.strip_prefix("server_port=") {
            let mut ports = val.split('-');
            let first = ports.next().unwrap_or("").trim();
            if let Ok(rtp) = first.parse::<u16>()
                && rtp > 0
            {
                let rtcp = ports
                    .next()
                    .and_then(|s| s.trim().parse::<u16>().ok())
                    .filter(|&p| p > 0)
                    .unwrap_or_else(|| rtp.saturating_add(1));
                return Some((rtp, rtcp));
            }
        }
    }
    None
}

fn take_cseq(next: &mut u32) -> u32 {
    let v = *next;
    *next = next.saturating_add(1);
    v
}

fn send_request(
    tcp: &mut TcpStream,
    method: &str,
    target: &str,
    cseq: u32,
    extra: &[(&str, &str)],
    body: &str,
) -> io::Result<()> {
    let mut msg =
        format!("{method} {target} RTSP/1.0\r\nCSeq: {cseq}\r\nUser-Agent: {USER_AGENT}\r\n");
    for (k, v) in extra {
        msg.push_str(k);
        msg.push_str(": ");
        msg.push_str(v);
        msg.push_str("\r\n");
    }
    if !body.is_empty() {
        use std::fmt::Write as _;
        let _ = writeln!(msg, "Content-Length: {}\r", body.len());
    }
    msg.push_str("\r\n");
    msg.push_str(body);
    tcp.write_all(msg.as_bytes())?;
    tcp.flush()
}

fn send_ok_response(
    tcp: &mut TcpStream,
    cseq: &str,
    extra: &[(&str, &str)],
    body: &str,
) -> io::Result<()> {
    let mut msg = format!("RTSP/1.0 200 OK\r\nCSeq: {cseq}\r\n");
    for (k, v) in extra {
        msg.push_str(k);
        msg.push_str(": ");
        msg.push_str(v);
        msg.push_str("\r\n");
    }
    if !body.is_empty()
        || extra
            .iter()
            .any(|(k, _)| k.eq_ignore_ascii_case("Content-Type"))
    {
        use std::fmt::Write as _;
        let _ = writeln!(msg, "Content-Length: {}\r", body.len());
    }
    msg.push_str("\r\n");
    msg.push_str(body);
    tcp.write_all(msg.as_bytes())?;
    tcp.flush()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::sync::Arc;

    #[cfg(unix)]
    #[test]
    fn udp_media_wakes_stream_without_tcp_control_data() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let tcp = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (_server_tcp, _) = listener.accept().unwrap();
        let udp = UdpSocket::bind("127.0.0.1:0").unwrap();
        let source = UdpSocket::bind("127.0.0.1:0").unwrap();
        source.send_to(b"RTP", udp.local_addr().unwrap()).unwrap();

        assert_eq!(
            wait_for_stream_data(&tcp, &udp, None, READ_SLICE).unwrap(),
            (false, true, false)
        );
    }

    fn await_rtsp_cseq(
        sock: &mut TcpStream,
        reader: &mut RtspReader,
        expected_method: &str,
    ) -> String {
        let mut buf = [0_u8; 4096];
        loop {
            let n = sock.read(&mut buf).unwrap();
            reader.feed(&buf[..n]);
            while let Some(item) = reader.next_item().unwrap() {
                if let IncomingItem::Rtsp(RtspMessage::Request {
                    method, headers, ..
                }) = item
                    && method == expected_method
                {
                    return headers.get("cseq").unwrap().clone();
                }
            }
        }
    }

    fn await_two_idr_requests(sock: &mut TcpStream, reader: &mut RtspReader) {
        let mut buf = [0_u8; 4096];
        let mut idr_requests = 0;
        while idr_requests < 2 {
            let n = sock.read(&mut buf).unwrap();
            assert_ne!(n, 0);
            reader.feed(&buf[..n]);
            while let Some(item) = reader.next_item().unwrap() {
                if let IncomingItem::Rtsp(RtspMessage::Request {
                    method,
                    headers,
                    body,
                }) = item
                    && method == "SET_PARAMETER"
                    && body.trim() == "wfd_idr_request"
                {
                    let status = if idr_requests == 0 {
                        "451 Unsupported parameter"
                    } else {
                        "200 OK"
                    };
                    let cseq = headers.get("cseq").unwrap();
                    write!(sock, "RTSP/1.0 {status}\r\nCSeq: {cseq}\r\n\r\n").unwrap();
                    idr_requests += 1;
                }
            }
        }
    }

    fn build_sample_wfd_interleaved_packet() -> Vec<u8> {
        let mut ts = Vec::new();
        let mut pat = [0xff_u8; 188];
        pat[..17].copy_from_slice(&[
            0x47, 0x40, 0x00, 0x10, 0x00, 0x00, 0xb0, 0x0d, 0, 1, 0xc1, 0, 0, 0, 1, 0xf0, 0x00,
        ]);
        let mut pmt = [0xff_u8; 188];
        pmt[..27].copy_from_slice(&[
            0x47, 0x50, 0x00, 0x10, 0x00, 0x02, 0xb0, 0x17, 0, 1, 0xc1, 0, 0, 0xe0, 0x10, 0xf0,
            0x00, 0x1B, 0xe1, 0x01, 0xf0, 0x00, 0x0f, 0xe1, 0x10, 0xf0, 0x00,
        ]);
        let mut audio = [0xff_u8; 188];
        audio[..22].copy_from_slice(&[
            0x47, 0x41, 0x10, 0x10, 0, 0, 1, 0xc0, 0, 12, 0x80, 0, 0, 0xff, 0xf1, 0x4c, 0x80, 0x01,
            0x3f, 0xfc, 0x12, 0x34,
        ]);
        let mut v1 = [0xff_u8; 188];
        let pes1 = b"\x00\x00\x01\xe0\x00\x00\x80\x00\x00\x00\x00\x00\x01\x67\x42\x00\x1e\x00\x00\x00\x01\x65\x88";
        v1[..4].copy_from_slice(&[0x47, 0x41, 0x01, 0x10]);
        v1[4..4 + pes1.len()].copy_from_slice(pes1);
        let mut v2 = [0xff_u8; 188];
        let pes2 = b"\x00\x00\x01\xe0\x00\x00\x80\x00\x00\x00\x00\x00\x01\x41\x9a";
        v2[..4].copy_from_slice(&[0x47, 0x41, 0x01, 0x11]);
        v2[4..4 + pes2.len()].copy_from_slice(pes2);

        ts.extend_from_slice(&pat);
        ts.extend_from_slice(&pmt);
        ts.extend_from_slice(&v1);
        ts.extend_from_slice(&audio);
        ts.extend_from_slice(&v2);

        let mut rtp = vec![0x80, 33, 0, 1, 0, 0, 0, 90, 0, 0, 0, 1];
        rtp.extend_from_slice(&ts);
        let mut framed = vec![b'$', 0];
        framed.extend_from_slice(&u16::try_from(rtp.len()).unwrap().to_be_bytes());
        framed.extend_from_slice(&rtp);
        framed
    }

    #[test]
    fn wfd_loopback_streams_video_and_audio_and_requests_a_fresh_keyframe() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("addr");

        let server_thread = std::thread::spawn(move || {
            let (mut sock, _) = listener.accept().expect("accept");
            sock.set_read_timeout(Some(Duration::from_secs(3)))
                .expect("timeout");
            let mut reader = RtspReader::new();
            let mut buf = [0_u8; 4096];

            // M1 OPTIONS from source -> client, then expect client M2 OPTIONS.
            sock.write_all(b"OPTIONS * RTSP/1.0\r\nCSeq: 1\r\nRequire: org.wfa.wfd1.0\r\n\r\n")
                .unwrap();
            let cseq = await_rtsp_cseq(&mut sock, &mut reader, "OPTIONS");
            sock.write_all(format!("RTSP/1.0 200 OK\r\nCSeq: {cseq}\r\n\r\n").as_bytes())
                .unwrap();

            // M3 GET_PARAMETER
            sock.write_all(
                b"GET_PARAMETER rtsp://localhost/wfd1.0 RTSP/1.0\r\nCSeq: 2\r\nContent-Type: text/parameters\r\nContent-Length: 39\r\n\r\nwfd_video_formats\r\nwfd_client_rtp_ports\r\n",
            )
            .unwrap();
            let n = sock.read(&mut buf).unwrap();
            reader.feed(&buf[..n]);
            let Some(IncomingItem::Rtsp(RtspMessage::Response {
                status: 200, body, ..
            })) = reader.next_item().unwrap()
            else {
                panic!("expected M3 200 OK");
            };
            assert!(body.contains("RTP/AVP/TCP;interleaved mode=play"));

            // M4 + M5 SET_PARAMETER trigger SETUP
            let m5 = format!(
                "wfd_presentation_URL: rtsp://127.0.0.1:{}/wfd1.0/streamid=0 none\r\nwfd_trigger_method: SETUP\r\n",
                addr.port()
            );
            let m5_hdr = format!(
                "SET_PARAMETER rtsp://localhost/wfd1.0 RTSP/1.0\r\nCSeq: 3\r\nContent-Type: text/parameters\r\nContent-Length: {}\r\n\r\n{m5}",
                m5.len()
            );
            sock.write_all(m5_hdr.as_bytes()).unwrap();

            let setup_cseq = await_rtsp_cseq(&mut sock, &mut reader, "SETUP");
            let r6 = format!(
                "RTSP/1.0 200 OK\r\nCSeq: {setup_cseq}\r\nSession: 998877;timeout=30\r\nTransport: RTP/AVP/TCP;interleaved=0-1\r\n\r\n"
            );
            sock.write_all(r6.as_bytes()).unwrap();

            let play_cseq = await_rtsp_cseq(&mut sock, &mut reader, "PLAY");
            let r7 = format!("RTSP/1.0 200 OK\r\nCSeq: {play_cseq}\r\nSession: 998877\r\n\r\n");
            sock.write_all(r7.as_bytes()).unwrap();

            // PLAY requests an IDR, and the refresh flag requests another one.
            await_two_idr_requests(&mut sock, &mut reader);

            // Stream PAT, PMT, AAC and H264 in RTP over TCP interleaved channel 0.
            sock.write_all(&build_sample_wfd_interleaved_packet())
                .unwrap();
        });

        let stop = Arc::new(AtomicBool::new(false));
        let stop_clone = Arc::clone(&stop);
        let mut got_play = false;
        let mut got_idr = false;
        let mut got_audio = false;
        run_wfd_client_with_refresh(
            &WfdConfig {
                server: addr,
                connect_timeout: Duration::from_secs(3),
                prefer_tcp_interleaved: true,
                auth_key: None,
                preferred_video_size: None,
                emit_raw_ts: false,
            },
            &stop,
            &AtomicBool::new(true),
            |ev| match ev {
                WfdEvent::Playing { .. } => got_play = true,
                WfdEvent::Audio(au) => {
                    assert_eq!(au.data, [0x12, 0x34]);
                    assert_eq!(au.sample_rate, 48_000);
                    got_audio = true;
                }
                WfdEvent::Video(au) if au.is_keyframe => {
                    got_idr = true;
                    stop_clone.store(true, Ordering::Relaxed);
                }
                _ => {}
            },
        )
        .expect("wfd client");

        server_thread.join().expect("server thread");
        assert!(got_play);
        assert!(got_idr);
        assert!(got_audio);
    }

    #[test]
    fn m3_get_parameter_ignores_unknown_keys_and_reports_video_capabilities() {
        let mut presentation_url = "rtsp://192.168.1.2/wfd1.0/streamid=0".to_owned();
        let mut transport = RtpTransport::TcpInterleaved;
        let req_body = "wfd_video_formats\r\nwfd_video_enctype\r\nwfd_video_bitrate\r\nwfd_current_video_info\r\nwfd_client_rtp_ports\r\nwfd_msg_type: m3rq\r\n";
        let reply = handle_server_request(
            "GET_PARAMETER",
            req_body,
            &mut transport,
            51000,
            None,
            &mut presentation_url,
            &mut |_| {},
        );
        assert!(reply.body.contains("wfd_video_enctype: 1 1\r\n"));
        assert!(reply.body.contains("wfd_video_bitrate: 8000000\r\n"));
        assert!(
            reply
                .body
                .contains("wfd_current_video_info: -1 -1 -1 -1\r\n")
        );
        assert!(
            reply
                .body
                .contains("wfd_client_rtp_ports: RTP/AVP/TCP;interleaved mode=play\r\n")
        );
        assert!(!reply.body.contains("wfd_msg_type"));

        // M4 SET_PARAMETER switching back to UDP updates active transport before SETUP.
        let _ = handle_server_request(
            "SET_PARAMETER",
            "wfd_client_rtp_ports: RTP/AVP/UDP;unicast 51000 0 mode=play\r\n",
            &mut transport,
            51000,
            None,
            &mut presentation_url,
            &mut |_| {},
        );
        assert_eq!(transport, RtpTransport::UdpUnicast { local_port: 51000 });
    }

    #[test]
    fn m3_prefers_aac_for_v2_and_keeps_legacy_audio_modes() {
        let reply = format_get_parameter_reply(
            "wfd_audio_codecs\r\nwfd_audio_codecs_v2\r\n",
            RtpTransport::TcpInterleaved,
            51000,
            None,
        );
        assert!(reply.contains("wfd_audio_codecs: AAC 00000001 00, LPCM 00000002 00\r\n"));
        assert!(reply.contains("wfd_audio_codecs_v2: 0 2 0 0 0\r\n"));
    }

    #[test]
    fn preferred_video_size_caps_wfd_video_formats_line() {
        for (size, expected_cea) in [
            (None, "000001ff"),
            (Some((640, 480)), "00000001"),
            (Some((1280, 720)), "00000060"),
            (Some((1920, 1080)), "00000180"),
        ] {
            let line = format_get_parameter_reply(
                "wfd_video_formats\r\n",
                RtpTransport::TcpInterleaved,
                51000,
                size,
            );
            let value = line
                .strip_prefix("wfd_video_formats: ")
                .and_then(|s| s.strip_suffix("\r\n"))
                .expect("wfd_video_formats value");
            // Exact 64-byte WFD 1.0 format required by MiPlay VideoFormats::parseFormatSpec.
            assert_eq!(value.len(), 64, "value={value:?}");
            assert_eq!(&value[..6], "40 00 ");
            assert_eq!(
                &value[6..38],
                format!("02 10 {expected_cea} 00000000 00000000")
            );
        }
    }

    #[test]
    fn parse_server_rtp_ports_parses_single_and_range() {
        assert_eq!(
            parse_server_rtp_ports(
                "RTP/AVP/UDP;unicast;client_port=51360-51361;server_port=34144-34145"
            ),
            Some((34144, 34145))
        );
        assert_eq!(
            parse_server_rtp_ports("RTP/AVP/UDP;unicast;server_port=5000"),
            Some((5000, 5001))
        );
        assert_eq!(parse_server_rtp_ports("RTP/AVP/TCP;interleaved=0-1;"), None);
    }

    #[test]
    fn rtcp_nack_sr_and_rr_wire_helpers_match_rfc_and_miplay() {
        let nack = build_rtcp_nack(0xDEAD_BEEF, 0x1234, 0x0005);
        assert_eq!(
            nack,
            [
                0x81, 0xcd, 0x00, 0x03, 0xde, 0xad, 0xbe, 0xef, 0xde, 0xad, 0xbe, 0xef, 0x12, 0x34,
                0x00, 0x05
            ]
        );
        let mut sr = [0_u8; 28];
        sr[0] = 0x80;
        sr[1] = 200;
        sr[4..8].copy_from_slice(&0xDEAD_BEEF_u32.to_be_bytes());
        sr[10..14].copy_from_slice(&0xABCD_1234_u32.to_be_bytes());
        assert_eq!(parse_rtcp_sr(&sr), Some((0xDEAD_BEEF, 0xABCD_1234)));

        let rr = build_rtcp_rr(0xDEAD_BEEF, [0x55; 24]);
        assert_eq!(&rr[0..4], &[0x81, 0xc9, 0x00, 0x07]);
        assert_eq!(&rr[4..8], &0xDEAD_BEEF_u32.to_be_bytes());
        assert_eq!(&rr[8..32], &[0x55; 24]);
    }

    fn complete_udp_rtsp_handshake(
        sock: &mut TcpStream,
        addr: SocketAddr,
        media_port: u16,
        control_port: u16,
    ) -> u16 {
        let mut reader = RtspReader::new();
        let mut buf = [0_u8; 4096];
        sock.write_all(b"OPTIONS * RTSP/1.0\r\nCSeq: 1\r\nRequire: org.wfa.wfd1.0\r\n\r\n")
            .unwrap();
        let cseq = await_rtsp_cseq(sock, &mut reader, "OPTIONS");
        sock.write_all(format!("RTSP/1.0 200 OK\r\nCSeq: {cseq}\r\n\r\n").as_bytes())
            .unwrap();

        sock.write_all(
            b"GET_PARAMETER rtsp://localhost/wfd1.0 RTSP/1.0\r\nCSeq: 2\r\nContent-Type: text/parameters\r\nContent-Length: 39\r\n\r\nwfd_video_formats\r\nwfd_client_rtp_ports\r\n",
        )
        .unwrap();
        let n = sock.read(&mut buf).unwrap();
        reader.feed(&buf[..n]);
        let Some(IncomingItem::Rtsp(RtspMessage::Response {
            status: 200, body, ..
        })) = reader.next_item().unwrap()
        else {
            panic!("expected M3 200 OK");
        };
        let client_port: u16 = body
            .lines()
            .find_map(|line| line.strip_prefix("wfd_client_rtp_ports: RTP/AVP/UDP;unicast "))
            .and_then(|rest| rest.split_whitespace().next())
            .and_then(|p| p.parse().ok())
            .expect("client udp port");

        let m5 = format!(
            "wfd_presentation_URL: rtsp://127.0.0.1:{}/wfd1.0/streamid=0 none\r\nwfd_trigger_method: SETUP\r\n",
            addr.port()
        );
        sock.write_all(
            format!(
                "SET_PARAMETER rtsp://localhost/wfd1.0 RTSP/1.0\r\nCSeq: 3\r\nContent-Type: text/parameters\r\nContent-Length: {}\r\n\r\n{m5}",
                m5.len()
            )
            .as_bytes(),
        )
        .unwrap();

        let setup_cseq = await_rtsp_cseq(sock, &mut reader, "SETUP");
        let r6 = format!(
            "RTSP/1.0 200 OK\r\nCSeq: {setup_cseq}\r\nSession: 4242;timeout=30\r\nTransport: RTP/AVP/UDP;unicast;client_port={client_port}-{};server_port={media_port}-{control_port}\r\n\r\n",
            client_port + 1
        );
        sock.write_all(r6.as_bytes()).unwrap();

        let play_cseq = await_rtsp_cseq(sock, &mut reader, "PLAY");
        sock.write_all(
            format!("RTSP/1.0 200 OK\r\nCSeq: {play_cseq}\r\nSession: 4242\r\n\r\n").as_bytes(),
        )
        .unwrap();
        client_port
    }

    #[test]
    fn udp_rtcp_nack_recovers_dropped_rtp_packet_without_idr_stall() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind tcp");
        let addr = listener.local_addr().expect("addr");
        let (media_sock, control_sock) = bind_rtp_rtcp_pair().expect("bind udp pair");
        let control_sock = control_sock.expect("adjacent rtcp socket");
        let media_port = media_sock.local_addr().unwrap().port();
        let control_port = control_sock.local_addr().unwrap().port();
        control_sock
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();

        let (nack_seen_tx, nack_seen_rx) = std::sync::mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_server = Arc::clone(&stop);
        let server_thread = std::thread::spawn(move || {
            let (mut sock, _) = listener.accept().expect("accept");
            sock.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
            let client_port =
                complete_udp_rtsp_handshake(&mut sock, addr, media_port, control_port);

            let raw_framed = build_sample_wfd_interleaved_packet();
            let full_ts = &raw_framed[4 + 12..];
            let make_pkt = |seq: u16, ts_slice: &[u8]| {
                let mut pkt = vec![0x80, 33, 0, 0, 0, 0, 0, 90, 0xde, 0xad, 0xbe, 0xef];
                pkt[2..4].copy_from_slice(&seq.to_be_bytes());
                pkt.extend_from_slice(ts_slice);
                pkt
            };
            let pkt1 = make_pkt(1, &full_ts[..188 * 2]);
            let pkt2 = make_pkt(2, &full_ts[188 * 2..188 * 4]);
            let pkt3 = make_pkt(3, &full_ts[188 * 4..]);

            let client_dst = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), client_port);
            media_sock.send_to(&pkt1, client_dst).unwrap();
            media_sock.send_to(&pkt3, client_dst).unwrap();

            let mut rtcp_in = [0_u8; 256];
            loop {
                let (len, _) = control_sock.recv_from(&mut rtcp_in).expect("receive rtcp");
                if len >= 16 && rtcp_in[0] == 0x81 && rtcp_in[1] == 0xcd {
                    let pid = u16::from_be_bytes([rtcp_in[12], rtcp_in[13]]);
                    assert_eq!(pid, 2);
                    nack_seen_tx.send(pid).unwrap();
                    media_sock.send_to(&pkt2, client_dst).unwrap();
                    break;
                }
            }
            // Keep the RTSP socket open until the client finishes processing the
            // recovered frame so closing with unread IDR/TEARDOWN bytes never RSTs.
            let _ = sock.set_read_timeout(Some(Duration::from_millis(20)));
            let mut drain = [0_u8; 1024];
            let deadline = Instant::now() + Duration::from_secs(2);
            while !stop_server.load(Ordering::Relaxed) && Instant::now() < deadline {
                let _ = sock.read(&mut drain);
            }
            let _ = sock.read(&mut drain);
        });

        let stop_clone = Arc::clone(&stop);
        let mut got_idr = false;
        run_wfd_client(
            &WfdConfig {
                server: addr,
                connect_timeout: Duration::from_secs(3),
                prefer_tcp_interleaved: false,
                auth_key: None,
                preferred_video_size: None,
                emit_raw_ts: false,
            },
            &stop,
            |ev| {
                if let WfdEvent::Video(au) = ev
                    && au.is_keyframe
                {
                    got_idr = true;
                    stop_clone.store(true, Ordering::Relaxed);
                }
            },
        )
        .expect("wfd udp client");

        server_thread.join().expect("server thread");
        assert_eq!(nack_seen_rx.recv().unwrap(), 2);
        assert!(got_idr);
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn teardown_waits_for_200_response_before_closing() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let addr = listener.local_addr().expect("local addr");
        let (done_tx, done_rx) = std::sync::mpsc::channel();

        let server_thread = std::thread::spawn(move || {
            let (mut sock, _) = listener.accept().expect("accept");
            sock.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
            let mut reader = RtspReader::new();
            let mut buf = [0_u8; 4096];

            // M1 OPTIONS
            sock.write_all(b"OPTIONS * RTSP/1.0\r\nCSeq: 1\r\nRequire: org.wfa.wfd1.0\r\n\r\n")
                .unwrap();
            loop {
                let n = sock.read(&mut buf).unwrap();
                reader.feed(&buf[..n]);
                let mut got_opt = false;
                while let Some(item) = reader.next_item().unwrap() {
                    if let IncomingItem::Rtsp(RtspMessage::Request {
                        method, headers, ..
                    }) = item
                        && method == "OPTIONS"
                    {
                        let cseq = headers.get("cseq").cloned().unwrap_or_default();
                        sock.write_all(
                            format!("RTSP/1.0 200 OK\r\nCSeq: {cseq}\r\n\r\n").as_bytes(),
                        )
                        .unwrap();
                        got_opt = true;
                    }
                }
                if got_opt {
                    break;
                }
            }

            // M3 + M5 trigger SETUP
            sock.write_all(
                b"GET_PARAMETER rtsp://localhost/wfd1.0 RTSP/1.0\r\nCSeq: 2\r\nContent-Type: text/parameters\r\nContent-Length: 39\r\n\r\nwfd_video_formats\r\nwfd_client_rtp_ports\r\n",
            )
            .unwrap();
            let n = sock.read(&mut buf).unwrap();
            reader.feed(&buf[..n]);
            let _ = reader.next_item().unwrap();

            let m5 = format!(
                "wfd_presentation_URL: rtsp://127.0.0.1:{}/wfd1.0/streamid=0 none\r\nwfd_trigger_method: SETUP\r\n",
                addr.port()
            );
            sock.write_all(
                format!(
                    "SET_PARAMETER rtsp://localhost/wfd1.0 RTSP/1.0\r\nCSeq: 3\r\nContent-Type: text/parameters\r\nContent-Length: {}\r\n\r\n{m5}",
                    m5.len()
                )
                .as_bytes(),
            )
            .unwrap();

            let mut setup_cseq = None;
            while setup_cseq.is_none() {
                let n = sock.read(&mut buf).unwrap();
                reader.feed(&buf[..n]);
                while let Some(item) = reader.next_item().unwrap() {
                    if let IncomingItem::Rtsp(RtspMessage::Request {
                        method, headers, ..
                    }) = item
                        && method == "SETUP"
                    {
                        setup_cseq = headers.get("cseq").cloned();
                    }
                }
            }
            sock.write_all(
                format!(
                    "RTSP/1.0 200 OK\r\nCSeq: {}\r\nSession: 998877;timeout=30\r\nTransport: RTP/AVP/TCP;interleaved=0-1\r\n\r\n",
                    setup_cseq.unwrap()
                )
                .as_bytes(),
            )
            .unwrap();

            let mut play_cseq = None;
            while play_cseq.is_none() {
                let n = sock.read(&mut buf).unwrap();
                reader.feed(&buf[..n]);
                while let Some(item) = reader.next_item().unwrap() {
                    if let IncomingItem::Rtsp(RtspMessage::Request {
                        method, headers, ..
                    }) = item
                        && method == "PLAY"
                    {
                        play_cseq = headers.get("cseq").cloned();
                    }
                }
            }
            sock.write_all(
                format!(
                    "RTSP/1.0 200 OK\r\nCSeq: {}\r\nSession: 998877\r\n\r\n",
                    play_cseq.unwrap()
                )
                .as_bytes(),
            )
            .unwrap();

            let mut teardown_cseq = None;
            while teardown_cseq.is_none() {
                let n = sock.read(&mut buf).unwrap();
                assert!(n > 0, "client closed before TEARDOWN");
                reader.feed(&buf[..n]);
                while let Some(item) = reader.next_item().unwrap() {
                    if let IncomingItem::Rtsp(RtspMessage::Request {
                        method, headers, ..
                    }) = item
                        && method == "TEARDOWN"
                    {
                        teardown_cseq = headers.get("cseq").cloned();
                    }
                }
            }

            // Delay TEARDOWN 200 OK slightly to confirm client waits for response instead of
            // closing the socket immediately after writing TEARDOWN.
            std::thread::sleep(Duration::from_millis(40));
            let r_td = format!(
                "RTSP/1.0 200 OK\r\nCSeq: {}\r\nSession: 998877\r\n\r\n",
                teardown_cseq.unwrap()
            );
            let write_ok = sock.write_all(r_td.as_bytes()).is_ok();
            let eof_after_resp = matches!(sock.read(&mut buf), Ok(0) | Err(_));
            done_tx.send((write_ok, eof_after_resp)).unwrap();
        });

        let stop = Arc::new(AtomicBool::new(false));
        let stop_clone = Arc::clone(&stop);
        run_wfd_client(
            &WfdConfig {
                server: addr,
                connect_timeout: Duration::from_secs(3),
                prefer_tcp_interleaved: true,
                auth_key: None,
                preferred_video_size: None,
                emit_raw_ts: false,
            },
            &stop,
            |ev| {
                if matches!(ev, WfdEvent::Playing { .. }) {
                    stop_clone.store(true, Ordering::Relaxed);
                }
            },
        )
        .expect("wfd client");

        server_thread.join().expect("server thread");
        let (write_ok, eof_after_resp) = done_rx.recv().expect("server report");
        assert!(
            write_ok,
            "client dropped TCP before receiving TEARDOWN 200 OK"
        );
        assert!(
            eof_after_resp,
            "client did not shut down write side after TEARDOWN 200 OK"
        );
    }

    #[test]
    fn connection_resets_are_recoverable_but_protocol_errors_are_not() {
        for kind in [
            io::ErrorKind::ConnectionReset,
            io::ErrorKind::ConnectionAborted,
            io::ErrorKind::ConnectionRefused,
            io::ErrorKind::TimedOut,
        ] {
            assert!(WfdError::Io(io::Error::from(kind)).is_recoverable());
        }
        assert!(WfdError::Closed.is_recoverable());
        assert!(WfdError::Timeout.is_recoverable());
        assert!(!WfdError::Protocol("RTSP 403".to_owned()).is_recoverable());
    }

    #[test]
    fn unexpected_tcp_eof_returns_recoverable_closed_error() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("addr");

        let server_thread = std::thread::spawn(move || {
            let (mut sock, _) = listener.accept().expect("accept");
            sock.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
            let mut reader = RtspReader::new();
            let mut buf = [0_u8; 4096];

            sock.write_all(b"OPTIONS * RTSP/1.0\r\nCSeq: 1\r\nRequire: org.wfa.wfd1.0\r\n\r\n")
                .unwrap();
            let cseq = await_rtsp_cseq(&mut sock, &mut reader, "OPTIONS");
            sock.write_all(format!("RTSP/1.0 200 OK\r\nCSeq: {cseq}\r\n\r\n").as_bytes())
                .unwrap();

            sock.write_all(
                b"GET_PARAMETER rtsp://localhost/wfd1.0 RTSP/1.0\r\nCSeq: 2\r\nContent-Type: text/parameters\r\nContent-Length: 39\r\n\r\nwfd_video_formats\r\nwfd_client_rtp_ports\r\n",
            )
            .unwrap();
            let n = sock.read(&mut buf).unwrap();
            reader.feed(&buf[..n]);
            let _ = reader.next_item().unwrap();

            let m5 = format!(
                "wfd_presentation_URL: rtsp://127.0.0.1:{}/wfd1.0/streamid=0 none\r\nwfd_trigger_method: SETUP\r\n",
                addr.port()
            );
            sock.write_all(
                format!(
                    "SET_PARAMETER rtsp://localhost/wfd1.0 RTSP/1.0\r\nCSeq: 3\r\nContent-Type: text/parameters\r\nContent-Length: {}\r\n\r\n{m5}",
                    m5.len()
                )
                .as_bytes(),
            )
            .unwrap();

            let setup_cseq = await_rtsp_cseq(&mut sock, &mut reader, "SETUP");
            sock.write_all(
                format!(
                    "RTSP/1.0 200 OK\r\nCSeq: {setup_cseq}\r\nSession: 7788;timeout=30\r\nTransport: RTP/AVP/TCP;interleaved=0-1\r\n\r\n"
                )
                .as_bytes(),
            )
            .unwrap();

            let play_cseq = await_rtsp_cseq(&mut sock, &mut reader, "PLAY");
            sock.write_all(
                format!("RTSP/1.0 200 OK\r\nCSeq: {play_cseq}\r\nSession: 7788\r\n\r\n").as_bytes(),
            )
            .unwrap();
            // Send FIN without TEARDOWN, then drain any in-flight RTSP requests.
            // Dropping an unread socket can send RST instead of FIN on Windows.
            sock.shutdown(std::net::Shutdown::Write).expect("send FIN");
            std::io::copy(&mut sock, &mut std::io::sink()).expect("drain client");
        });

        let stop = AtomicBool::new(false);
        let err = run_wfd_client(
            &WfdConfig {
                server: addr,
                connect_timeout: Duration::from_secs(3),
                prefer_tcp_interleaved: true,
                auth_key: None,
                preferred_video_size: None,
                emit_raw_ts: false,
            },
            &stop,
            |_| {},
        )
        .expect_err("abrupt peer FIN must return WfdError::Closed");
        server_thread.join().expect("server thread");
        assert!(matches!(err, WfdError::Closed), "unexpected error: {err:?}");
        assert!(err.is_recoverable());
    }

    #[test]
    fn rtsp_reader_rejects_desynced_binary_stream_as_recoverable_closed() {
        assert!(looks_like_rtsp_start(b"RTSP/1.0 200 OK\r\n"));
        assert!(looks_like_rtsp_start(
            b"RTSP/1.0 200 OK\r\nCSeq: 5\r\n\r\n$\x00\x03\xbc"
        ));
        assert!(looks_like_rtsp_start(
            b"GET_PARAMETER rtsp://localhost/wfd1.0"
        ));
        assert!(looks_like_rtsp_start(
            b"TIME_OFFSET rtsp://localhost/wfd1.0"
        ));
        assert!(!looks_like_rtsp_start(&[0x80, 0x21, 0x00, 0x01]));
        assert!(!looks_like_rtsp_start(&[0x47, 0x40, 0x00, 0x10]));

        let mut reader = RtspReader::new();
        reader.feed(&[0x80, 0x21, 0x00, 0x01, 0xde, 0xad, 0xbe, 0xef]);
        let err = reader
            .next_item()
            .expect_err("non-$ binary garbage must not wedge RtspReader");
        assert!(matches!(err, WfdError::Closed));
        assert!(err.is_recoverable());
    }

    #[test]
    fn stall_idr_nudges_are_bounded_for_static_paused_screens() {
        let t0 = Instant::now();
        // Before 4s, no nudge.
        assert!(!should_send_stall_idr(Duration::from_secs(3), 0, None, t0));
        // At 4s, first nudge fires.
        let t4 = t0 + Duration::from_secs(4);
        assert!(should_send_stall_idr(Duration::from_secs(4), 0, None, t4));
        // Immediately after first nudge, rate-limited until another 4s pass.
        assert!(!should_send_stall_idr(
            Duration::from_secs(6),
            1,
            Some(t4),
            t0 + Duration::from_secs(6)
        ));
        // At 8s, second nudge fires.
        let t8 = t0 + Duration::from_secs(8);
        assert!(should_send_stall_idr(
            Duration::from_secs(8),
            1,
            Some(t4),
            t8
        ));
        // After 2 nudges on a paused screen, stop spamming IDR requests.
        assert!(!should_send_stall_idr(
            Duration::from_secs(60),
            VIDEO_STALL_MAX_IDR_NUDGES,
            Some(t8),
            t0 + Duration::from_secs(60)
        ));
    }

    #[test]
    fn rtsp_control_liveness_distinguishes_paused_screen_from_dead_link() {
        let t0 = Instant::now();
        // Healthy paused screen: M16 / IDR responses clear unanswered_rtsp_since.
        assert!(!should_timeout_unanswered_rtsp(
            None,
            t0 + Duration::from_secs(600)
        ));
        // Probe just sent: still within timeout.
        assert!(!should_timeout_unanswered_rtsp(
            Some(t0),
            t0 + Duration::from_secs(11)
        ));
        // Dead link: RTSP control unanswered for >= 12s triggers reconnect.
        assert!(should_timeout_unanswered_rtsp(
            Some(t0),
            t0 + RTSP_CONTROL_RESPONSE_TIMEOUT
        ));
    }
}
