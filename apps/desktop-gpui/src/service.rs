//! In-process control of the native Lyra receiver.
//!
//! The shell drives mc_daemon::receive_probe directly on a worker thread, so
//! there is no child process, no console window and no IPC hop.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};

use mc_daemon::NativeEvent;
use mc_daemon::receive_probe::{self, OfferMode, ReceiveOptions};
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
        /// Peer socket address (`ip:port`).
        addr: String,
        /// Whether the peer shares the signed-in Xiaomi account.
        same_account: bool,
    },
    /// A peer's primary link closed.
    PeerDisconnected {
        /// Peer short device id.
        did: String,
    },
    /// Free-form log line.
    Log(String),
}

/// Owns the receiver worker thread and the event queue it feeds.
pub struct Service {
    stop: Option<Arc<AtomicBool>>,
    join: Option<JoinHandle<()>>,
    events: Arc<Mutex<Vec<ServiceEvent>>>,
    running: bool,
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
        }
    }

    /// Whether the receiver is currently running.
    #[must_use]
    pub fn is_running(&self) -> bool {
        self.running
    }

    /// Starts the receiver on a worker thread.
    pub fn start(
        &mut self,
        name: &str,
        inbox: PathBuf,
        clipboard: bool,
        port: u16,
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

        let inbox_dir = inbox;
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
                    None,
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
    }

    /// Takes every queued event.
    #[must_use]
    pub fn drain(&self) -> Vec<ServiceEvent> {
        self.events
            .lock()
            .map(|mut queue| std::mem::take(&mut *queue))
            .unwrap_or_default()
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
            peer_addr,
            same_account,
            ..
        } => ServiceEvent::PeerConnected {
            did: peer_did,
            addr: peer_addr,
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
        NativeEvent::ClipboardReceived { char_count, .. } => {
            ServiceEvent::Log(format!("收到剪贴板（{char_count} 字符）"))
        }
        NativeEvent::ClipboardSent { channel, .. } => {
            ServiceEvent::Log(format!("剪贴板已同步（{channel}）"))
        }
        other => ServiceEvent::Log(format!("{other:?}")),
    }
}
