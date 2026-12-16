//! In-process control of the native Lyra receiver.
//!
//! The shell drives mc_daemon::receive_probe directly on a worker thread, so
//! there is no child process, no console window and no IPC hop.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};

use mc_daemon::NativeEvent;
use mc_daemon::native_send;
use mc_daemon::receive_probe::{self, OfferMode, ReceiveOptions, ServiceCommand};
use mc_proto::did::DidShort;

/// Default advertised device id.
const DEVICE_ID: &str = "0F1E2D3C";

/// Something the receiver thread reports to the UI.
#[derive(Debug, Clone)]
pub enum ServiceEvent {
    /// The receiver bound its sockets and started advertising.
    Started {
        /// Bound UDP port.
        port: u16,
        /// Device id being advertised.
        did: String,
        /// Account hash being advertised, empty when signed out.
        account_hash: String,
    },
    /// The receiver loop returned.
    Stopped,
    /// A file was published to the inbox.
    FileReceived {
        /// Published file name.
        name: String,
        /// Size in bytes.
        bytes: u64,
    },
    /// A peer opened the primary link.
    PeerConnected {
        /// Peer short device id.
        did: String,
        /// Whether the peer shares the signed-in Xiaomi account.
        same_account: bool,
    },
    /// A peer's primary link closed.
    PeerDisconnected {
        /// Peer short device id.
        did: String,
    },
    /// A fresh round of mDNS discovery finished.
    PeersDiscovered {
        /// Nearby devices, same-account peers first.
        peers: Vec<Discovered>,
    },
    /// A send to a phone finished.
    SendFinished {
        /// Files delivered.
        files: usize,
        /// Total bytes delivered.
        bytes: u64,
        /// Peer it went to, for the history row.
        peer: String,
    },
    /// A send to a phone failed.
    SendFailed(String),
    /// A synced phone forwarded a lock-screen notification (`notifi_trans`).
    PhoneNotification {
        /// Human-readable app label (e.g. `微信`).
        app_name: String,
        /// Phone model name when known.
        device_name: String,
        /// Notification title.
        title: String,
        /// Notification body.
        content: String,
        /// Verification code extracted from the text, when present.
        verify_code: Option<String>,
    },
    /// The notification subscription state changed.
    NotificationSync {
        /// Lifecycle state: `disabled`, `waiting_mesh`, `subscribing`,
        /// `awaiting_phone_permission`, `switch_off`, `active` or `error`.
        state: String,
        /// Number of subscribed phone apps while active.
        subscribed_count: usize,
        /// Optional detail / error message.
        message: String,
    },
    /// A remote clipboard update was applied to the local pasteboard.
    ClipboardReceived {
        /// Source device short id.
        source_did: String,
        /// Truncated preview of the received text, for the sync log.
        preview: String,
        /// Total Unicode scalar count of the received text.
        char_count: usize,
    },
    /// A local clipboard update was pushed to a connected peer.
    ClipboardSent {
        /// Local pasteboard sequence counter.
        sequence: u64,
        /// Transport channel name (`"mesh"` or `"channel"`).
        channel: String,
        /// Truncated preview of the text that was sent, for the sync log.
        preview: String,
    },
    /// Free-form log line.
    Log(String),
}

/// A nearby device as discovery reports it.
#[derive(Debug, Clone)]
pub struct Discovered {
    /// Short device id.
    pub did: String,
    /// Advertised model or name (e.g. `Xiaomi 16`).
    pub name: String,
    /// Peer IPv4 address.
    pub ip: String,
    /// UDP/KCP link port.
    pub port: u16,
    /// Whether the peer shares the signed-in Xiaomi account.
    pub same_account: bool,
}

/// Owns the receiver worker thread and the event queue it feeds.
pub struct Service {
    stop: Option<Arc<AtomicBool>>,
    join: Option<JoinHandle<()>>,
    events: Arc<Mutex<Vec<ServiceEvent>>>,
    running: bool,
    /// The device id and account hash the receiver last advertised with.
    identity: (Option<DidShort>, String),
    /// Display name to report to the phone on a send.
    name: String,
    /// Set while a discovery round or a send is running, so the UI can
    /// refuse to stack a second one on top.
    busy: Arc<AtomicBool>,
    /// Control channel into the running receiver (runtime toggles that must
    /// not restart the service, such as notification sync).
    commands: Option<Sender<ServiceCommand>>,
}

impl Service {
    /// Builds a stopped service handle.
    #[must_use]
    pub fn new() -> Self {
        Self {
            stop: None,
            join: None,
            events: Arc::new(Mutex::new(Vec::new())),
            running: false,
            identity: (None, String::new()),
            name: String::new(),
            busy: Arc::new(AtomicBool::new(false)),
            commands: None,
        }
    }

    /// Whether the receiver is currently running.
    #[must_use]
    pub fn is_running(&self) -> bool {
        self.running
    }

    /// Identity for an outbound session to a phone (mirroring): the enrolled
    /// short DID and certificate bundle when signed in, otherwise the fixed
    /// stranger id the receiver also falls back to.
    #[must_use]
    pub fn mirror_identity(
        &self,
    ) -> (
        DidShort,
        Option<mc_identity::cloud_cert::IdentityCertBundle>,
    ) {
        let bundle = mc_identity::cloud_cert::IdentityCertBundle::load(
            &mc_identity::cloud_cert::IdentityCertBundle::default_path(),
        )
        .ok();
        let identity = bundle
            .as_ref()
            .and_then(|b| DidShort::parse(&b.did_short).ok())
            .or_else(|| DidShort::parse(DEVICE_ID).ok())
            .expect("DEVICE_ID is a valid literal");
        (identity, bundle)
    }

    /// Starts the receiver on a worker thread.
    pub fn start(
        &mut self,
        name: &str,
        inbox: PathBuf,
        clipboard: bool,
        port: u16,
        notification_sync: bool,
    ) -> Result<(), String> {
        if self.running {
            return Ok(());
        }
        // Same-account advertising needs the Xiaomi-signed bundle; fall back
        // to the fixed stranger-device id when it is absent.
        let bundle = mc_identity::cloud_cert::IdentityCertBundle::load(
            &mc_identity::cloud_cert::IdentityCertBundle::default_path(),
        )
        .ok();
        let identity = match &bundle {
            Some(b) => DidShort::parse(&b.did_short).map_err(|error| error.to_string())?,
            None => DidShort::parse(DEVICE_ID).map_err(|error| error.to_string())?,
        };
        let stop = Arc::new(AtomicBool::new(false));
        let worker_stop = Arc::clone(&stop);
        let events = Arc::clone(&self.events);
        let advertised = name.to_owned();
        self.identity = (Some(identity), String::new());
        self.name = name.to_owned();

        let inbox_dir = inbox;
        let (command_tx, command_rx) = std::sync::mpsc::channel();
        let join = thread::Builder::new()
            .name("mcl-native-serve".to_owned())
            .spawn(move || {
                let options = ReceiveOptions {
                    template: None,
                    identity,
                    name: &advertised,
                    phone: None,
                    port,
                    duration: None,
                    offer_mode: OfferMode::ReceiveFiles,
                    inbox_dir,
                    auto_accept: true,
                    clipboard,
                    external_clipboard: false,
                    notification_sync,
                    identity_bundle: bundle,
                };
                let sink = Arc::clone(&events);
                let on_event = move |event: NativeEvent| {
                    if let Ok(mut queue) = sink.lock() {
                        queue.push(map_event(event));
                    }
                };
                let outcome = receive_probe::run_with_stop_and_commands(
                    &options,
                    &worker_stop,
                    Some(&command_rx),
                    Some(&on_event),
                );
                if let Err(error) = outcome
                    && let Ok(mut queue) = events.lock()
                {
                    queue.push(ServiceEvent::Log(format!("服务异常：{error}")));
                }
                if let Ok(mut queue) = events.lock() {
                    queue.push(ServiceEvent::Stopped);
                }
            })
            .map_err(|error| format!("无法启动服务线程：{error}"))?;

        self.stop = Some(stop);
        self.join = Some(join);
        self.commands = Some(command_tx);
        self.running = true;
        Ok(())
    }

    /// Signals the receiver to stop and waits for the worker to leave.
    ///
    /// Waiting (bounded) matters: an immediate restart would race the old
    /// thread for the mDNS socket and briefly double-advertise.
    pub fn stop(&mut self) {
        if let Some(stop) = self.stop.take() {
            stop.store(true, Ordering::SeqCst);
        }
        if let Some(join) = self.join.take() {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while !join.is_finished() && std::time::Instant::now() < deadline {
                thread::sleep(std::time::Duration::from_millis(25));
            }
            if join.is_finished() {
                let _ = join.join();
            }
            // A stuck worker is left detached; process exit reclaims it.
        }
        self.running = false;
        self.commands = None;
    }

    /// Toggles lock-screen notification sync on the running receiver without
    /// restarting it, the way the macOS app does. Returns `false` when the
    /// receiver is not running or its command channel is gone.
    pub fn set_notification_sync(&self, enabled: bool) -> bool {
        self.send_command(ServiceCommand::SetNotificationSync { enabled })
    }

    /// Asks the running receiver to re-read `notification-apps.json`
    /// (unsubscribing removed packages, subscribing new ones).
    pub fn reload_notification_config(&self) -> bool {
        self.send_command(ServiceCommand::ReloadNotificationConfig)
    }

    /// Asks the running receiver to open the same-account `00150323` mesh to
    /// `peer`; this is the transport used by both clipboard and notification sync.
    pub fn connect_mesh(&self, peer: std::net::SocketAddr) -> bool {
        self.send_command(ServiceCommand::ConnectMesh(peer))
    }

    /// Posts one command to the receiver loop.
    fn send_command(&self, command: ServiceCommand) -> bool {
        self.commands
            .as_ref()
            .is_some_and(|tx| tx.send(command).is_ok())
    }

    /// Asks the receiver which account hash it is advertising with.
    ///
    /// `receive_probe` prints it but does not surface it through events, so
    /// the shell reads it back from the bundle the same way `start` does.
    fn account_hash(&self) -> String {
        mc_identity::cloud_cert::IdentityCertBundle::load(
            &mc_identity::cloud_cert::IdentityCertBundle::default_path(),
        )
        .map(|bundle| bundle.uid_hash_hex)
        .unwrap_or_else(|_| "0000".to_owned())
    }

    /// Runs one round of mDNS discovery and reports the result through the
    /// event queue (`PeersDiscovered`).
    ///
    /// Discovery needs the device id, so it is a no-op while the receiver is
    /// stopped. Refuses to start when another round is already running.
    pub fn discover(&mut self) -> bool {
        let Some((Some(identity), _)) = Some(self.identity.clone()) else {
            return false;
        };
        if self.busy.swap(true, Ordering::SeqCst) {
            return false;
        }
        let events = Arc::clone(&self.events);
        let busy = Arc::clone(&self.busy);
        let account = self.account_hash();
        let spawned = thread::Builder::new()
            .name("mcl-discover".to_owned())
            .spawn(move || {
                let non_zero =
                    (!account.is_empty() && account != "0000").then_some(account.as_str());
                let result = native_send::discover_peers(
                    identity,
                    non_zero,
                    std::time::Duration::from_secs(3),
                );
                let peers = result.unwrap_or_else(|error| {
                    if let Ok(mut queue) = events.lock() {
                        queue.push(ServiceEvent::Log(format!("发现设备失败：{error}")));
                    }
                    Vec::new()
                });
                let discovered: Vec<Discovered> = peers
                    .into_iter()
                    .map(|peer| Discovered {
                        did: peer.did,
                        name: peer.name,
                        ip: peer.ip,
                        port: peer.port,
                        same_account: peer.same_account,
                    })
                    .collect();
                if let Ok(mut queue) = events.lock() {
                    queue.push(ServiceEvent::PeersDiscovered { peers: discovered });
                }
                busy.store(false, Ordering::SeqCst);
            });
        if spawned.is_err() {
            self.busy.store(false, Ordering::SeqCst);
            return false;
        }
        true
    }

    /// Sends files to a discovered phone.
    ///
    /// The transfer runs on its own thread and reports `SendFinished` or
    /// `SendFailed`. Refuses to start while another job holds the busy flag.
    pub fn send(&mut self, peer: &Discovered, files: Vec<PathBuf>) -> bool {
        let Some(identity) = self.identity.0 else {
            return false;
        };
        if files.is_empty() {
            return false;
        }
        if self.busy.swap(true, Ordering::SeqCst) {
            return false;
        }
        let events = Arc::clone(&self.events);
        let busy = Arc::clone(&self.busy);
        let bundle = mc_identity::cloud_cert::IdentityCertBundle::load(
            &mc_identity::cloud_cert::IdentityCertBundle::default_path(),
        )
        .ok();
        let name = self.name.clone();
        let peer_name = peer.name.clone();
        let Ok(addr) = format!("{}:{}", peer.ip, peer.port).parse() else {
            self.busy.store(false, Ordering::SeqCst);
            return false;
        };
        let spawned = thread::Builder::new()
            .name("mcl-native-send".to_owned())
            .spawn(move || {
                let options = native_send::SendOptions {
                    identity,
                    name,
                    peer: addr,
                    files,
                    timeout: std::time::Duration::from_secs(120),
                    identity_bundle: bundle,
                };
                let outcome = native_send::send_files(&options);
                if let Ok(mut queue) = events.lock() {
                    match outcome {
                        Ok(report) => queue.push(ServiceEvent::SendFinished {
                            files: report.files_sent,
                            bytes: report.total_bytes,
                            peer: peer_name,
                        }),
                        Err(error) => queue.push(ServiceEvent::SendFailed(format!(
                            "发送到 {peer_name} 失败：{error}"
                        ))),
                    }
                }
                busy.store(false, Ordering::SeqCst);
            });
        if spawned.is_err() {
            self.busy.store(false, Ordering::SeqCst);
            return false;
        }
        true
    }

    /// Whether a discovery round or a send is running.
    #[must_use]
    pub fn is_busy(&self) -> bool {
        self.busy.load(Ordering::SeqCst)
    }

    /// Takes every queued event.
    #[must_use]
    pub fn drain(&self) -> Vec<ServiceEvent> {
        self.events
            .lock()
            .map(|mut queue| std::mem::take(&mut *queue))
            .unwrap_or_default()
    }

    /// Queues an event as if the worker had reported it (headless tests only).
    #[cfg(all(test, feature = "headless-tests"))]
    pub(crate) fn push_event_for_test(&self, event: ServiceEvent) {
        if let Ok(mut queue) = self.events.lock() {
            queue.push(event);
        }
    }
}

impl Default for Service {
    fn default() -> Self {
        Self::new()
    }
}

/// Maps a daemon event onto something the panel can show.
fn map_event(event: NativeEvent) -> ServiceEvent {
    match event {
        NativeEvent::ServerStarted {
            port,
            did,
            account_hash,
            ..
        } => ServiceEvent::Started {
            port,
            did,
            account_hash,
        },
        NativeEvent::PeerConnected {
            peer_did,
            same_account,
            ..
        } => ServiceEvent::PeerConnected {
            did: peer_did,
            same_account,
        },
        NativeEvent::PeerDisconnected { peer_did } => {
            ServiceEvent::PeerDisconnected { did: peer_did }
        }
        NativeEvent::FileReceived {
            filename, bytes, ..
        } => ServiceEvent::FileReceived {
            name: filename,
            bytes,
        },
        NativeEvent::FileReceiveFailed { error, .. } => {
            ServiceEvent::Log(format!("接收失败：{error}"))
        }
        NativeEvent::ClipboardReceived {
            source_did,
            preview,
            char_count,
            ..
        } => ServiceEvent::ClipboardReceived {
            source_did,
            preview,
            char_count,
        },
        NativeEvent::ClipboardSent {
            sequence,
            channel,
            preview,
        } => ServiceEvent::ClipboardSent {
            sequence,
            channel,
            preview,
        },
        NativeEvent::PhoneNotificationReceived {
            device_name,
            app_name,
            title,
            content,
            verify_code,
            ..
        } => ServiceEvent::PhoneNotification {
            app_name,
            device_name,
            title,
            content,
            verify_code,
        },
        NativeEvent::NotificationSyncStateChanged {
            state,
            subscribed_count,
            message,
            ..
        } => ServiceEvent::NotificationSync {
            state,
            subscribed_count,
            message,
        },
        NativeEvent::EventsDropped { count } => {
            ServiceEvent::Log(format!("事件队列积压，已丢弃 {count} 条旧事件"))
        }
        other => ServiceEvent::Log(format!("{other:?}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clipboard_events_keep_the_text_preview() {
        let received = map_event(NativeEvent::ClipboardReceived {
            source_did: "28DD5FF0".to_owned(),
            preview: "手机复制的文本".to_owned(),
            char_count: 7,
            text: "手机复制的文本".to_owned(),
        });
        match received {
            ServiceEvent::ClipboardReceived {
                source_did,
                preview,
                char_count,
            } => {
                assert_eq!(source_did, "28DD5FF0");
                assert_eq!(preview, "手机复制的文本");
                assert_eq!(char_count, 7);
            }
            other => panic!("expected ClipboardReceived, got {other:?}"),
        }

        let sent = map_event(NativeEvent::ClipboardSent {
            sequence: 4,
            channel: "mesh".to_owned(),
            preview: "本机复制的文本".to_owned(),
        });
        match sent {
            ServiceEvent::ClipboardSent {
                sequence,
                channel,
                preview,
            } => {
                assert_eq!(sequence, 4);
                assert_eq!(channel, "mesh");
                assert_eq!(preview, "本机复制的文本");
            }
            other => panic!("expected ClipboardSent, got {other:?}"),
        }
    }
}
