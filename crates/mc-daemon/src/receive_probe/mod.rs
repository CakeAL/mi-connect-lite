//! Native-share discovery, phone-initiated physical link, and end-to-end
//! native `miLyraShareTransfer` / `miexpress` file receiving.

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::fs::File;
use std::io::{self, ErrorKind, Write as _};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use crate::HelloRole;
use crate::mesh_initiator::{
    AccountPairFlow, AccountPairRejectStage, AccountPairStep, MeshInitiator, MeshInitiatorStep,
};
use mc_clipboard::codec::{
    BroadcastMessage, ClipChannelMessage, ClipPacket, ClipboardItem, MODULE_ID_MESSAGE_CENTER,
    SERVICE_NAME as CLIPBOARD_SERVICE, TOPIC_NAME as CLIPBOARD_TOPIC_NAME,
    encode_message_center_clipboard,
};
use mc_clipboard::pasteboard::{NoopPasteboard, Pasteboard, SystemPasteboard};
use mc_clipboard::sync::ClipboardBridge;
use mc_core::notification::{
    AppSubscriptionResult, CODE_SUCCESS, InboundNotifTrans, NOTIFICATION_CONFIG_FILENAME,
    NotificationDeduplicator, NotificationSubscriptionConfig, NotificationSyncState,
    TOPIC_NOTIFI_TRANS, decode_inbound as decode_notif_trans, encode_query_request,
    encode_subscribe_request, encode_unsubscribe_request, is_package_allowed,
    is_valid_package_name, load_or_init_config, stale_subscribed_packages,
};
use mc_discovery::responder::{Responder, Visibility};
use mc_express::live::{ExpressDataServer, StreamEvent, generate_transfer_key};
use mc_identity::account_pair::AccountPairResponder;
use mc_identity::cloud_cert::IdentityCertBundle;
use mc_identity::logical_crypto::RecordKey;
use mc_identity::socket_crypto::{self, FragmentReassembler};
use mc_identity::trust::{
    EVENT_AUTH_RESP, EVENT_BIND_RESP, TrustChannelSession, TrustStep, bytes_to_hex_lower,
    hex_to_bytes,
};
use mc_proto::announce::{self, AccountPairMessage, Announcement, FileAuthRequest};
use mc_proto::channel::{
    self, ChannelPayload, DEFAULT_CHANNEL_MTU, PortRequest, SocketNegotiation,
    SocketNegotiationResponse, StreamEventType, StreamSendMeta, USER_INFO_PLATFORM_MACOS,
    USER_INFO_SYSTEM_DATA,
};
use mc_proto::did::DidShort;
use mc_proto::discovery::ComputerAdvert;
use mc_proto::express::{AppId, FILE_TRANSFER_SERVICE, ServiceName};
use mc_proto::express_frame::{
    ByteStreamChunk, ByteStreamReassembler, Frame as ExpressFrame, Handshake as ExpressHandshake,
    SELECTOR_BYTE_STREAM, SELECTOR_STREAM_SND, StreamRcvBegin, StreamRcvEnd, StreamSend,
};
use mc_proto::file_send::{
    FileInfo, FileSendComplete, FileSendProtocol, FileSendRequest, FileSendRequestResponse,
    TYPE_SEND_COMPLETE, TYPE_SEND_COMPLETE_RESPONSE, TYPE_SEND_REQUEST, TYPE_SEND_REQUEST_RESPONSE,
};
use mc_proto::hello::Hello;
use mc_proto::kcp::{CONV, Command, Segment};
use mc_proto::logical::{self, ConnectionRequest};
use mc_proto::message_center::{STATIC_TOPIC_ID_CLIPBOARD, decode_topics};
use mc_transport::endpoint::{Endpoint, Message, keepalive_request_counter};
use mc_transport::link::{Envelope, KIND_ENCRYPTED};
use ring::rand::{SecureRandom as _, SystemRandom};

const POLL_INTERVAL: Duration = Duration::from_millis(20);
const MDNS_POLL_TIMEOUT: Duration = Duration::ZERO;
const MESH_KEEPALIVE_INTERVAL: Duration = Duration::from_secs(10);
const MESH_OFFLINE_SYNC_DELAY: Duration = Duration::from_millis(80);
const IDLE_TIMEOUT: Duration = Duration::from_secs(60);
const MESH_IDLE_TIMEOUT: Duration = Duration::from_secs(180);
const PROBE_CHANNEL_ID: u32 = 1;
const EXPRESS_DATA_CONNECTIONS: i8 = 8;
/// `ChannelPayload::Message` type tag carrying a native `ClipPacket`.
pub(crate) const CLIP_MESSAGE_TYPE: u16 = 1;
/// `ChannelPayload::Message` type tag carrying a [`ClipChannelMessage`] lazy-pull frame.
pub(crate) const CLIP_PULL_MESSAGE_TYPE: u16 = 2;
const CLIPBOARD_POLL_INTERVAL: Duration = Duration::from_millis(300);

/// Which Lyra service a negotiated channel serves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ServiceKind {
    FileTransfer,
    Clipboard,
    Mesh,
    TrustService,
    CameraP2p,
    DistributedHardware,
    Synergy,
}

/// File transfer event emitted by a `pcmanager:synergy` mirror drag-and-drop channel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SynergyEvent {
    /// One Mac -> phone dragged file finished sending and was acknowledged by the phone.
    FileSent {
        session_id: u64,
        filename: String,
        bytes: u64,
    },
    /// One Mac -> phone dragged file failed to transfer.
    SendFailed {
        session_id: u64,
        filename: String,
        error: String,
    },
    /// One Phone -> Mac dragged file finished arriving and was staged to `path`.
    FileReceived {
        session_id: u64,
        filename: String,
        path: PathBuf,
        bytes: u64,
    },
}

struct SynergyIncomingStream {
    session_id: u64,
    filename: String,
    total_length: i64,
    received: i64,
    temp_path: PathBuf,
    file: File,
}

pub(crate) fn format_synergy_tag(session_id: u64, count: usize) -> String {
    format!("{{\n    \"sessionId\": {session_id},\n    \"count\": {count}\n}}")
}

pub(crate) fn parse_synergy_session_id(extra: &str) -> u64 {
    serde_json::from_str::<serde_json::Value>(extra)
        .ok()
        .and_then(|val| val.get("sessionId").and_then(serde_json::Value::as_u64))
        .unwrap_or(0)
}

#[derive(Clone, Copy)]
enum PendingTrustKind {
    Bind,
    Auth,
}

struct PendingTrustRequest {
    link_remote: SocketAddr,
    channel_port: u16,
    kind: PendingTrustKind,
}

struct TrustRuntimeState {
    identity_did: String,
    user_id: String,
    rsa_pub_pkcs1: Option<Vec<u8>>,
    touch_id_available: bool,
    next_request_id: u64,
    pending: HashMap<u64, PendingTrustRequest>,
}

impl TrustRuntimeState {
    fn new(identity_did: String, user_id: String) -> Self {
        Self {
            identity_did,
            user_id,
            rsa_pub_pkcs1: None,
            touch_id_available: false,
            next_request_id: 1,
            pending: HashMap::new(),
        }
    }

    fn alloc_request(
        &mut self,
        link_remote: SocketAddr,
        channel_port: u16,
        kind: PendingTrustKind,
    ) -> u64 {
        let id = self.next_request_id;
        self.next_request_id = self.next_request_id.saturating_add(1);
        self.pending.insert(
            id,
            PendingTrustRequest {
                link_remote,
                channel_port,
                kind,
            },
        );
        id
    }
}

/// How far to advance the phone-initiated exchange.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum OfferMode {
    /// Observe incoming offers without replying.
    Observe,
    /// Complete key exchange only.
    ExchangeKeys,
    /// Confirm the logical link without opening file data sockets.
    ConfirmLink,
    /// Advance through full native file transfer.
    ReceiveFiles,
}

/// Summary of one file saved by the native receiver.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReceivedFile {
    /// Express stream identifier.
    pub stream_id: i32,
    /// Saved destination path.
    pub path: PathBuf,
    /// Total file size in bytes.
    pub bytes: u64,
    /// SHA-256 digest of the saved file.
    pub sha256: [u8; 32],
}

/// Runtime options for native receiving.
#[allow(clippy::struct_excessive_bools)]
pub struct ReceiveOptions<'a> {
    /// Optional `AppData` template file (`--clone`).
    pub template: Option<&'a Path>,
    /// Local short device ID.
    pub identity: DidShort,
    /// Advertised device name shown in Xiaomi Share.
    pub name: &'a str,
    /// Optional peer IPv4/IPv6 filter.
    pub phone: Option<IpAddr>,
    /// UDP port to bind (`0` for ephemeral).
    pub port: u16,
    /// Optional duration limit (`None` runs until Ctrl-C / SIGTERM).
    pub duration: Option<Duration>,
    /// Stage to advance the offer to.
    pub offer_mode: OfferMode,
    /// Directory where received files are published.
    pub inbox_dir: PathBuf,
    /// Whether to accept incoming `FileSendRequest` offers automatically.
    pub auto_accept: bool,
    /// Whether to serve `com.milink.service:universalClipboard` channels.
    pub clipboard: bool,
    /// When `true`, local pasteboard reads/writes are driven externally via
    /// [`ServiceCommand::PushClipboardText`] and [`crate::NativeEvent::ClipboardReceived`]
    /// using [`NoopPasteboard`] instead of spawning `pbpaste`/`pbcopy`/`osascript`.
    pub external_clipboard: bool,
    /// Whether to advertise `com.milink.service:NotificationTrans` and subscribe
    /// to lock-screen phone notifications over `00150323` `notifi_trans`.
    pub notification_sync: bool,
    /// Whether any Xiaomi device on the LAN can discover this computer via
    /// multicast mDNS and send anonymous file offers. When `false` (default),
    /// multicast announcements are disabled, mDNS replies are sent unicast only
    /// to verified same-account peer IPs, and non-same-account inbound `Hello`
    /// frames are ignored.
    pub discoverable_by_everyone: bool,
    /// Optional Xiaomi-signed certificate bundle enabling `00 41 0e` advertising
    /// and same-account `AccountPairHandshake` (`trust_level = 10`).
    pub identity_bundle: Option<IdentityCertBundle>,
}

/// Control commands sent to a running receiver loop (typically via `mc-ffi`).
#[derive(Debug, Clone)]
pub enum ServiceCommand {
    /// Initiates or refreshes an outbound same-account `00150323` `MessageCenter`
    /// mesh connection on the receiver's single bound UDP socket.
    ConnectMesh(SocketAddr),
    /// Closes any proactive outbound `00150323` mesh state.
    DisconnectMesh,
    /// Pushes a host-observed local clipboard update immediately to synced peers.
    PushClipboardText(String),
    /// Pushes a host-observed local clipboard image (`mime`, raw bytes) as a
    /// `needs_channel_pull = true` broadcast served lazily over `ClipChannel`.
    PushClipboardImage {
        /// Canonical MIME type (e.g. `"image/png"`).
        mime: String,
        /// Encoded image payload (bounded by `MAX_CLIPBOARD_ITEM_BYTES`).
        bytes: Vec<u8>,
    },
    /// Synchronizes local Touch ID availability and cached RSA-2048 public key (270B DER hex)
    /// used by `MiTrustService` status queries (`578 -> 577`).
    UpdateTrustCapability {
        /// Optional lowercase hex of the 270-byte PKCS#1 RSA public key (`None` if unbound).
        rsa_pub_pkcs1_hex: Option<String>,
        /// Whether macOS Touch ID is currently available on this host.
        touch_id_available: bool,
    },
    /// Delivers the host's response to an earlier [`crate::NativeEvent::TrustAuthRequest`].
    SubmitTrustResponse {
        /// Correlation ID from [`crate::NativeEvent::TrustAuthRequest`].
        request_id: u64,
        /// Whether key generation (`bind`) or Touch ID signing (`auth`) succeeded.
        ok: bool,
        /// Lowercase hex 270B RSA pubkey (`bind`) or 256B RSA signature (`auth`).
        data_hex: String,
        /// Error code sent back to the phone when `ok == false` (e.g. `2` = user cancelled).
        error_code: i32,
    },
    /// Enables or disables lock-screen phone notification sync (`notifi_trans`) at runtime.
    SetNotificationSync {
        /// Whether lock-screen notification sync should be active.
        enabled: bool,
    },
    /// Reloads `notification-apps.json` from the per-user `mcl` configuration
    /// directory, unsubscribing removed packages
    /// and re-subscribing the updated list on any synced mesh link.
    ReloadNotificationConfig,
    /// Updates the destination directory used for incoming file transfers
    /// without restarting the receiver or dropping active peers.
    SetInboxDir(PathBuf),
    /// Enables or disables interactive user approval for incoming file offers.
    SetTransferApproval {
        /// When `true`, incoming `FileSendRequest` offers emit
        /// [`crate::NativeEvent::FileTransferApprovalRequested`] and wait for
        /// [`ServiceCommand::RespondFileOffer`] instead of auto-accepting.
        require_approval: bool,
    },
    /// Responds to a pending [`crate::NativeEvent::FileTransferApprovalRequested`].
    RespondFileOffer {
        /// Correlation ID from the approval request event.
        offer_id: u64,
        /// `true` to accept and start receiving; `false` to reject.
        accept: bool,
    },
    /// Adds a verified same-account peer IP to the mDNS responder's unicast
    /// allowlist (used when `discoverable_by_everyone` is disabled so peers
    /// found via active mDNS/BLE scans can discover this host).
    AllowPeerIp(std::net::IpAddr),
    /// Pauses or resumes the same-account `00150323` Mesh around active
    /// mirror/camera media sessions so both desktop hosts delegate media
    /// choreography to the shared Rust core.
    SetMediaActive(bool),
}

/// Default path to the user-editable JSON notification subscription list
/// (`notification-apps.json` in the per-user `mcl` configuration directory).
#[must_use]
pub fn notification_config_path() -> PathBuf {
    crate::config::Config::default_path().with_file_name(NOTIFICATION_CONFIG_FILENAME)
}

const NOTIFY_INITIAL_SUBSCRIBE_DELAY: Duration = Duration::from_millis(400);
const NOTIFY_RETRY_INTERVAL: Duration = Duration::from_secs(4);
const NOTIFY_MAX_RETRIES: u8 = 15;

struct NotificationRuntimeState {
    enabled: bool,
    config_path: PathBuf,
    config: NotificationSubscriptionConfig,
    config_error: Option<String>,
    state: NotificationSyncState,
    dedup: NotificationDeduplicator,
    next_subscribe_at: Option<Instant>,
    retry_attempts: u8,
}

impl NotificationRuntimeState {
    fn new(enabled: bool, config_path: PathBuf) -> Self {
        let mut runtime = Self {
            enabled,
            config_path,
            config: NotificationSubscriptionConfig::default(),
            config_error: None,
            state: if enabled {
                NotificationSyncState::WaitingMesh
            } else {
                NotificationSyncState::Disabled
            },
            dedup: NotificationDeduplicator::default(),
            next_subscribe_at: None,
            retry_attempts: 0,
        };
        if enabled {
            let _ = runtime.reload_config();
        }
        runtime
    }

    fn reload_config(&mut self) -> Result<(), String> {
        match load_or_init_config(&self.config_path) {
            Ok(cfg) => {
                self.config = cfg;
                self.config_error = None;
                Ok(())
            }
            Err(err) => {
                let msg = err.to_string();
                eprintln!("notification config load failed: {msg}");
                self.config_error = Some(msg.clone());
                Err(msg)
            }
        }
    }

    fn emit_state(&self, peer_did: &str, on_event: Option<&dyn Fn(crate::NativeEvent)>) {
        let Some(cb) = on_event else {
            return;
        };
        let (state, subscribed_count, message) = match &self.state {
            NotificationSyncState::Disabled => ("disabled", 0, String::new()),
            NotificationSyncState::WaitingMesh => ("waiting_mesh", 0, String::new()),
            NotificationSyncState::Subscribing => ("subscribing", 0, String::new()),
            NotificationSyncState::AwaitingPhonePermission => (
                "awaiting_phone_permission",
                0,
                "请在手机上点击允许同步通知".to_owned(),
            ),
            NotificationSyncState::SwitchOff => (
                "switch_off",
                0,
                "手机端互联互通或跨设备通知开关未开启".to_owned(),
            ),
            NotificationSyncState::Active { subscribed_count } => {
                ("active", *subscribed_count, String::new())
            }
            NotificationSyncState::Error { message } => ("error", 0, message.clone()),
        };
        cb(crate::NativeEvent::NotificationSyncStateChanged {
            peer_did: peer_did.to_owned(),
            state: state.to_owned(),
            subscribed_count,
            message,
        });
    }

    fn schedule_subscribe(&mut self, delay: Duration) {
        if self.enabled {
            self.retry_attempts = 0;
            self.next_subscribe_at = Some(Instant::now() + delay);
        }
    }
}

/// Runs the independent native Lyra receiver until `duration` expires or a stop signal arrives.
pub fn run_with_options(options: &ReceiveOptions<'_>) -> Result<(), Box<dyn std::error::Error>> {
    let stop = super::install_signal_flag().map_err(io::Error::other)?;
    run_with_stop(options, &stop, None)?;
    Ok(())
}

/// Runs the independent native Lyra receiver with an explicit stop flag and optional event callback.
pub fn run_with_stop(
    options: &ReceiveOptions<'_>,
    stop: &std::sync::atomic::AtomicBool,
    on_event: Option<&dyn Fn(crate::NativeEvent)>,
) -> Result<LoopSummary, Box<dyn std::error::Error>> {
    run_with_stop_and_commands(options, stop, None, on_event)
}

fn build_receiver_txt_record(
    options: &ReceiveOptions<'_>,
    port: u16,
) -> Result<mc_proto::discovery::TxtRecord, Box<dyn std::error::Error>> {
    if let Some(template) = options.template {
        return Ok(super::computer_txt(
            template,
            options.identity,
            options.name,
            Some(port),
        )?);
    }
    if let Some(bundle) = &options.identity_bundle {
        let advert = ComputerAdvert::with_account(
            options.identity,
            bundle.uid_hash_bytes(),
            options.name,
            port,
        );
        let device_type = u8::try_from(bundle.device_type)
            .ok()
            .filter(|&dt| mc_proto::discovery::is_computer_device_type(dt))
            .unwrap_or_else(mc_proto::platform::lyra_device_type);
        return Ok(super::computer_record_with_device_type(
            &advert,
            options.identity,
            options.name,
            device_type,
        ));
    }
    let advert = ComputerAdvert::without_account(options.identity, options.name, port);
    Ok(super::computer_record(
        &advert,
        options.identity,
        options.name,
    ))
}

fn bind_receiver_udp_socket(requested_port: u16) -> std::io::Result<(UdpSocket, Option<String>)> {
    match UdpSocket::bind(("0.0.0.0", requested_port)) {
        Ok(socket) => Ok((socket, None)),
        Err(err)
            if requested_port != 0
                && matches!(
                    err.kind(),
                    std::io::ErrorKind::PermissionDenied | std::io::ErrorKind::AddrInUse
                ) =>
        {
            let socket = UdpSocket::bind(("0.0.0.0", 0))?;
            let actual_port = socket.local_addr()?.port();
            let note = format!(
                "UDP 端口 {requested_port} 被系统保留或占用（{err}），已自动改用端口 {actual_port}"
            );
            Ok((socket, Some(note)))
        }
        Err(err) => Err(err),
    }
}

fn start_receiver_responder(
    options: &ReceiveOptions<'_>,
    port: u16,
    on_event: Option<&dyn Fn(crate::NativeEvent)>,
) -> Result<Responder, Box<dyn std::error::Error>> {
    let record = build_receiver_txt_record(options, port)?;
    let mut responder = Responder::with_timeout(options.identity, record, MDNS_POLL_TIMEOUT)
        .map_err(|error| format!("无法绑定 mDNS 发现端口 (UDP 5353)：{error}"))?;
    responder.set_visibility(if options.discoverable_by_everyone {
        Visibility::Everyone
    } else {
        Visibility::SameAccountOnly {
            account_hash: options
                .identity_bundle
                .as_ref()
                .map(IdentityCertBundle::uid_hash_bytes),
        }
    });
    if let Err(error) = responder.announce() {
        let warning = format!("<- mDNS initial announce warning: {error}");
        eprintln!("{warning}");
        emit_diagnostic(on_event, warning);
    }
    Ok(responder)
}

/// Runs the independent native Lyra receiver with an explicit stop flag, optional control
/// command receiver, and optional event callback.
pub fn run_with_stop_and_commands(
    options: &ReceiveOptions<'_>,
    stop: &std::sync::atomic::AtomicBool,
    commands: Option<&Receiver<ServiceCommand>>,
    on_event: Option<&dyn Fn(crate::NativeEvent)>,
) -> Result<LoopSummary, Box<dyn std::error::Error>> {
    // Resolve the advertised name once so mDNS, Hello, file responses and the
    // same-account mesh all report the same identity. Windows falls back to the
    // real computer name when the caller left it blank; macOS keeps the input.
    let effective_name = crate::platform::effective_device_name(options.name);
    let options = with_effective_name(options, &effective_name);
    let (socket, fallback_note) = bind_receiver_udp_socket(options.port)?;
    if let Some(note) = fallback_note {
        eprintln!("<- {note}");
        emit_diagnostic(on_event, note);
    }
    socket.set_read_timeout(Some(Duration::from_millis(500)))?;
    let port = socket.local_addr()?.port();
    let mut responder = start_receiver_responder(&options, port, on_event)?;
    let peer = options
        .phone
        .map_or_else(|| "any Xiaomi device".to_owned(), |phone| phone.to_string());
    let account_label = options
        .identity_bundle
        .as_ref()
        .map_or("off", |b| b.uid_hash_hex.as_str());
    let visibility_label = if options.discoverable_by_everyone {
        "everyone"
    } else {
        "same-account-only"
    };
    println!(
        "Advertising {:?} ({}, account {}, visibility {}); listening on UDP {port} for {peer} (inbox {}, clipboard {})",
        options.name,
        options.identity,
        account_label,
        visibility_label,
        options.inbox_dir.display(),
        if options.clipboard {
            if options.external_clipboard {
                "external"
            } else {
                "on"
            }
        } else {
            "off"
        }
    );
    if let Some(cb) = on_event {
        cb(crate::NativeEvent::ServerStarted {
            port,
            did: options.identity.to_text(),
            account_hash: options
                .identity_bundle
                .as_ref()
                .map_or_else(|| "0000".to_owned(), |b| b.uid_hash_hex.clone()),
        });
    }

    let summary = if options.clipboard && options.external_clipboard {
        let mut bridge = ClipboardBridge::new(options.identity.to_text(), NoopPasteboard::new())?;
        run_udp_loop_with_clipboard_and_events(
            &socket,
            Some(&mut responder),
            &options,
            Some(&mut bridge),
            stop,
            commands,
            on_event,
        )?
    } else {
        let mut bridge = if options.clipboard {
            Some(ClipboardBridge::new_best_effort(
                options.identity.to_text(),
                SystemPasteboard::new(),
            ))
        } else {
            None
        };
        run_udp_loop_with_clipboard_and_events(
            &socket,
            Some(&mut responder),
            &options,
            bridge.as_mut(),
            stop,
            commands,
            on_event,
        )?
    };
    let _ = responder.withdraw();
    println!(
        "{} phone-initiated link(s), {} kind-17 control message(s), {} file(s) saved",
        summary.greeted, summary.control, summary.saved_total
    );
    Ok(summary)
}

/// Clones the runtime options with the resolved device name substituted.
fn with_effective_name<'a>(options: &'a ReceiveOptions<'_>, name: &'a str) -> ReceiveOptions<'a> {
    ReceiveOptions {
        name,
        template: options.template,
        identity: options.identity,
        phone: options.phone,
        port: options.port,
        duration: options.duration,
        offer_mode: options.offer_mode,
        inbox_dir: options.inbox_dir.clone(),
        auto_accept: options.auto_accept,
        clipboard: options.clipboard,
        external_clipboard: options.external_clipboard,
        notification_sync: options.notification_sync,
        discoverable_by_everyone: options.discoverable_by_everyone,
        identity_bundle: options.identity_bundle.clone(),
    }
}

/// Summary counters returned by the native receiver loop.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct LoopSummary {
    /// Number of phone-initiated Hello sessions greeted.
    pub greeted: u32,
    /// Number of Kind-17 control messages processed.
    pub control: u32,
    /// Total number of received files saved to disk.
    pub saved_total: usize,
}

/// Core UDP receive loop without a clipboard bridge (used by file-transfer tests).
#[cfg(test)]
pub(crate) fn run_udp_loop(
    socket: &UdpSocket,
    responder: Option<&mut Responder>,
    options: &ReceiveOptions<'_>,
    stop: &std::sync::atomic::AtomicBool,
) -> Result<LoopSummary, Box<dyn std::error::Error>> {
    run_udp_loop_with_clipboard::<SystemPasteboard>(socket, responder, options, None, stop)
}

#[cfg(test)]
pub(crate) fn run_udp_loop_with_clipboard<P: Pasteboard>(
    socket: &UdpSocket,
    responder: Option<&mut Responder>,
    options: &ReceiveOptions<'_>,
    clipboard: Option<&mut ClipboardBridge<P>>,
    stop: &std::sync::atomic::AtomicBool,
) -> Result<LoopSummary, Box<dyn std::error::Error>> {
    run_udp_loop_with_clipboard_and_events(socket, responder, options, clipboard, stop, None, None)
}

include!("commands.rs");
include!("loop_driver.rs");
include!("session.rs");
include!("channel_io.rs");

#[cfg(test)]
mod tests {
    include!("tests.rs");
}
