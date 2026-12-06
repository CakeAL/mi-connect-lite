//! Native `PhoneMirror` / `LiveScreen` (秒享桌面) client over Lyra + `MiPlay` WFD RTSP.
//!
//! Opens a secondary encrypted Lyra channel to `com.xiaomi.mirror:cast`, exchanges
//! `duo.screen.*` control messages, spawns [`mc_mirror::wfd_rtsp::run_wfd_client`] once the
//! phone advertises its RTSP `port`, and forwards touch/mouse/keyboard/navigation commands back to
//! the phone.

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use mc_identity::cloud_cert::IdentityCertBundle;
use mc_mirror::ts_demux::VideoAccessUnit;
use mc_mirror::wfd_rtsp::{WfdConfig, WfdEvent, run_wfd_client};
use mc_mirror::wire::{
    self, CommandType, MSG_COMMAND, MSG_FINGER, MSG_KEYBOARD, MSG_MOUSE, MSG_SCREEN_ACTION,
    MSG_SCREEN_CONFIG_CHANGED, MSG_SCREEN_PERMISSION, MSG_SIMPLE_EVENT, MouseAction, ProtoCommand,
    ProtoFinger, ProtoKeyEvent, ProtoKeyboard, ProtoMouse, ProtoScreenAction,
    ProtoScreenConfigurationChanged, ProtoScreenPermission, ProtoSimpleEvent, ScreenActionKind,
    ScreenConfiguration, TouchAction,
};
use mc_proto::channel::ChannelPayload;
use mc_proto::did::DidShort;

use crate::native_send::{ChannelClient, negotiate_service_channel};

const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(15);

/// Options to start a `PhoneMirror` (`LiveScreen`) session with a phone peer.
#[derive(Clone)]
pub struct MirrorOptions {
    /// Local short device ID.
    pub identity: DidShort,
    /// Display name presented during handshake.
    pub name: String,
    /// Target phone UDP address (`ip:port`).
    pub peer: SocketAddr,
    /// Optional Xiaomi-signed certificate bundle for same-account `AccountPairHandshake`.
    pub identity_bundle: Option<IdentityCertBundle>,
    /// Requested logical width hint (pixels).
    pub width: u32,
    /// Requested logical height hint (pixels).
    pub height: u32,
    /// Optional auto-stop timeout (used by CLI diagnostics).
    pub duration: Option<Duration>,
}

/// Lifecycle state transitions reported to the UI / CLI.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum MirrorStateEvent {
    /// Connecting to Lyra `com.xiaomi.mirror:cast`.
    Connecting,
    /// Control channel open; waiting for phone stream setup or user confirmation.
    AwaitingPhoneConfirmation,
    /// Phone configured mirror screen and RTSP server port.
    Configured {
        /// Phone-assigned session ID.
        session_id: u64,
        /// Phone-assigned virtual screen ID.
        screen_id: u32,
        /// Video width in pixels.
        width: u32,
        /// Video height in pixels.
        height: u32,
        /// Phone WFD RTSP TCP port.
        mirror_port: u32,
        /// Whether phone screen is landscape.
        is_landscape: bool,
    },
    /// Active WFD RTSP stream receiving video frames.
    Streaming {
        /// Video width in pixels.
        width: u32,
        /// Video height in pixels.
        height: u32,
        /// Video codec name (`"h264"` or `"hevc"`).
        codec: String,
    },
    /// Mirror session ended cleanly or with an error.
    Stopped {
        /// Human-readable reason (`"stopped"` or error text).
        reason: String,
    },
}

/// Input event forwarded from Mac mirror window to the phone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MirrorInputCommand {
    /// Mouse click / move / wheel event.
    Mouse {
        /// Mouse action code matching [`MouseAction`].
        action: MouseAction,
        /// Phone X pixel coordinate.
        x: i32,
        /// Phone Y pixel coordinate.
        y: i32,
        /// Scroll wheel delta.
        scroll_delta: i32,
    },
    /// Single-finger touch down/move/up.
    Touch {
        /// Touch action code matching [`TouchAction`].
        action: TouchAction,
        /// Phone X pixel coordinate.
        x: i32,
        /// Phone Y pixel coordinate.
        y: i32,
    },
    /// Android navigation command (`Home`, `Back`, `Menu`).
    Command {
        /// Navigation button command.
        command_type: CommandType,
        /// Pressed (`true`) or released (`false`).
        down: bool,
    },
    /// Keyboard event or UTF-8 text input.
    Key {
        /// Android keycode.
        code: i32,
        /// Modifier bitmask.
        meta: i32,
        /// Pressed (`true`) or released (`false`).
        down: bool,
        /// Optional UTF-8 character/string payload.
        text: String,
    },
}

/// Asynchronous mirror controller used by macOS UI (`mc-ffi`).
pub struct MirrorController {
    stop: Arc<AtomicBool>,
    input_tx: mpsc::Sender<MirrorInputCommand>,
    join: Option<JoinHandle<()>>,
}

impl MirrorController {
    /// Launches a background mirror session on a dedicated worker thread.
    pub fn start(
        options: MirrorOptions,
        on_video: impl Fn(VideoAccessUnit) + Send + Sync + 'static,
        on_state: impl Fn(MirrorStateEvent) + Send + Sync + 'static,
    ) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let (input_tx, input_rx) = mpsc::channel();
        let stop_bg = Arc::clone(&stop);
        let on_video = Arc::new(on_video);
        let on_state = Arc::new(on_state);
        let join = std::thread::Builder::new()
            .name("mcl-mirror".to_owned())
            .spawn(move || {
                let video_cb = Arc::clone(&on_video);
                let state_cb = Arc::clone(&on_state);
                match run_mirror_blocking(
                    &options,
                    &stop_bg,
                    Some(&input_rx),
                    move |au| video_cb(au),
                    move |st| state_cb(st),
                ) {
                    Ok(()) => on_state(MirrorStateEvent::Stopped {
                        reason: "stopped".to_owned(),
                    }),
                    Err(err) => on_state(MirrorStateEvent::Stopped {
                        reason: err.to_string(),
                    }),
                }
            })
            .ok();

        Self {
            stop,
            input_tx,
            join,
        }
    }

    /// Queues an input command for immediate transmission on the mirror control channel.
    #[must_use]
    pub fn send_input(&self, cmd: MirrorInputCommand) -> bool {
        self.input_tx.send(cmd).is_ok()
    }

    /// Signals the mirror session to tear down and joins its worker thread.
    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.join.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for MirrorController {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Runs a blocking mirror session until `stop` becomes `true` or `options.duration` elapses.
#[allow(clippy::too_many_lines)]
pub fn run_mirror_blocking(
    options: &MirrorOptions,
    stop: &AtomicBool,
    input_rx: Option<&mpsc::Receiver<MirrorInputCommand>>,
    on_video: impl Fn(VideoAccessUnit) + Send + Sync + 'static,
    mut on_state: impl FnMut(MirrorStateEvent),
) -> Result<(), Box<dyn std::error::Error>> {
    on_state(MirrorStateEvent::Connecting);
    let started = Instant::now();
    let deadline = started + HANDSHAKE_TIMEOUT;

    let (mut primary, mut channel) = negotiate_service_channel(
        options.identity,
        &options.name,
        options.peer,
        wire::SERVICE_MIRROR_CAST,
        options.identity_bundle.as_ref(),
        started,
        deadline,
    )?;

    on_state(MirrorStateEvent::AwaitingPhoneConfirmation);

    let initial_session_id = fresh_session_id();

    // Match LiveScreen: send minimal OPEN_MIRROR_SCREEN on the main display.
    let open_action = ProtoScreenAction {
        session_id: initial_session_id,
        screen_id: 0,
        action: ScreenActionKind::OpenMirrorScreen as u32,
        ..ProtoScreenAction::default()
    };
    send_control(&mut channel, MSG_SCREEN_ACTION, &open_action.encode())?;

    let mut active_session_id = initial_session_id;
    let mut active_screen_id = 0_u32;
    let mut active_width = options.width;
    let mut active_height = options.height;
    let mut active_mirror_port = 0_u32;
    let mut got_config = false;
    let mut retried_open = false;

    let video_cb = Arc::new(on_video);
    let mut rtsp_stop: Option<Arc<AtomicBool>> = None;
    let mut rtsp_handle: Option<JoinHandle<()>> = None;
    let (rtsp_ev_tx, rtsp_ev_rx) = mpsc::channel::<Result<(u32, u32, &'static str), String>>();
    let mut streaming_notified = false;
    let mut active_codec: Option<&'static str> = None;

    while !stop.load(Ordering::Relaxed)
        && options
            .duration
            .is_none_or(|limit| started.elapsed() < limit)
    {
        let _ = primary.tick()?;
        if primary.last_ping.elapsed() >= Duration::from_secs(15) {
            primary.send_keepalive_ping()?;
        }

        if !got_config && !retried_open && started.elapsed() >= Duration::from_secs(3) {
            retried_open = true;
            eprintln!("-> mirror retrying OpenMirrorScreen after clearing stale session");
            let close_action = ProtoScreenAction {
                session_id: active_session_id,
                screen_id: active_screen_id,
                action: ScreenActionKind::CloseScreen as u32,
                ..ProtoScreenAction::default()
            };
            let _ = send_control(&mut channel, MSG_SCREEN_ACTION, &close_action.encode());
            for _ in 0..15 {
                let _ = channel.poll_raw();
                std::thread::sleep(Duration::from_millis(20));
            }
            active_session_id = fresh_session_id();
            let reopen_action = ProtoScreenAction {
                session_id: active_session_id,
                screen_id: 0,
                action: ScreenActionKind::OpenMirrorScreen as u32,
                ..ProtoScreenAction::default()
            };
            send_control(&mut channel, MSG_SCREEN_ACTION, &reopen_action.encode())?;
        }

        if let Ok(ev) = rtsp_ev_rx.try_recv() {
            match ev {
                Ok((_, _, codec)) if !streaming_notified => {
                    streaming_notified = true;
                    active_codec = Some(codec);
                    on_state(MirrorStateEvent::Streaming {
                        width: active_width,
                        height: active_height,
                        codec: codec.to_owned(),
                    });
                }
                Ok(_) => {}
                Err(err) => {
                    eprintln!("<- mirror WFD RTSP error: {err}");
                }
            }
        }

        for raw in channel.poll_raw()? {
            let Some(payload) = channel.decode_channel_payload(&raw)? else {
                continue;
            };
            let bytes = match payload {
                ChannelPayload::Bytes(b) | ChannelPayload::Message { payload: b, .. } => b,
            };
            let Ok((msg_type, body)) = wire::decode_envelope(&bytes) else {
                continue;
            };
            match msg_type {
                MSG_SCREEN_CONFIG_CHANGED => {
                    if let Ok(cfg) = ProtoScreenConfigurationChanged::decode(body) {
                        got_config = true;
                        eprintln!(
                            "<- mirror config screen={} cfg={} {}x{} port={} landscape={}",
                            cfg.screen_id,
                            cfg.configuration,
                            cfg.width,
                            cfg.height,
                            cfg.port,
                            cfg.is_landscape
                        );
                        if cfg.session_id != 0 {
                            active_session_id = cfg.session_id;
                        }
                        if cfg.screen_id != 0 {
                            active_screen_id = cfg.screen_id;
                        }
                        if cfg.width > 0 {
                            active_width = cfg.width;
                        }
                        if cfg.height > 0 {
                            active_height = cfg.height;
                        }
                        if cfg.configuration == ScreenConfiguration::PrepareCheck as u32 {
                            let prep = ProtoScreenAction {
                                session_id: active_session_id,
                                screen_id: active_screen_id,
                                action: ScreenActionKind::PrepareResult as u32,
                                width: options.width,
                                height: options.height,
                                prepare_result: 1,
                                is_support_display_adjust: true,
                                ..ProtoScreenAction::default()
                            };
                            send_control(&mut channel, MSG_SCREEN_ACTION, &prep.encode())?;
                        }
                        if cfg.ack {
                            let ack = ProtoScreenConfigurationChanged {
                                session_id: cfg.session_id,
                                screen_id: cfg.screen_id,
                                configuration: cfg.configuration,
                                ack: true,
                                ..ProtoScreenConfigurationChanged::default()
                            };
                            send_control(&mut channel, MSG_SCREEN_CONFIG_CHANGED, &ack.encode())?;
                        }
                        if streaming_notified && cfg.port == 0 {
                            if let Some(codec) = active_codec {
                                on_state(MirrorStateEvent::Streaming {
                                    width: active_width,
                                    height: active_height,
                                    codec: codec.to_owned(),
                                });
                            }
                        } else {
                            on_state(MirrorStateEvent::Configured {
                                session_id: active_session_id,
                                screen_id: active_screen_id,
                                width: active_width,
                                height: active_height,
                                mirror_port: cfg.port,
                                is_landscape: cfg.is_landscape,
                            });
                        }
                        if cfg.port > 0 && cfg.port != active_mirror_port {
                            active_mirror_port = cfg.port;
                            if let Some(prev_stop) = rtsp_stop.take() {
                                prev_stop.store(true, Ordering::Relaxed);
                            }
                            if let Some(prev) = rtsp_handle.take() {
                                let _ = prev.join();
                            }
                            let Ok(port_u16) = u16::try_from(cfg.port) else {
                                continue;
                            };
                            let server = SocketAddr::new(options.peer.ip(), port_u16);
                            let child_stop = Arc::new(AtomicBool::new(false));
                            let child_stop_bg = Arc::clone(&child_stop);
                            let vcb = Arc::clone(&video_cb);
                            let ev_tx = rtsp_ev_tx.clone();
                            let w = active_width;
                            let h = active_height;
                            let handle = std::thread::Builder::new()
                                .name("mcl-wfd-rtsp".to_owned())
                                .spawn(move || {
                                    let cfg = WfdConfig {
                                        server,
                                        connect_timeout: Duration::from_secs(5),
                                        prefer_tcp_interleaved: false,
                                        auth_key: None,
                                    };
                                    let res = run_wfd_client(&cfg, &child_stop_bg, |ev| match ev {
                                        WfdEvent::Video(au) => {
                                            let codec_name = match au.codec {
                                                mc_mirror::ts_demux::VideoCodec::H264 => "h264",
                                                mc_mirror::ts_demux::VideoCodec::Hevc => "hevc",
                                            };
                                            let _ = ev_tx.send(Ok((w, h, codec_name)));
                                            vcb(au);
                                        }
                                        WfdEvent::Playing {
                                            transport,
                                            presentation_url,
                                        } => {
                                            eprintln!(
                                                "<- WFD RTSP Playing via {transport:?} ({presentation_url})"
                                            );
                                        }
                                        WfdEvent::EncryptionParams { enc_type } => {
                                            eprintln!("<- WFD encryption params: {enc_type}");
                                        }
                                    });
                                    match res {
                                        Ok(()) => eprintln!("<- mirror WFD RTSP exited cleanly"),
                                        Err(err) => {
                                            let _ = ev_tx.send(Err(err.to_string()));
                                        }
                                    }
                                })
                                .ok();
                            rtsp_stop = Some(child_stop);
                            rtsp_handle = handle;
                        }
                    }
                }
                MSG_SCREEN_PERMISSION => {
                    if let Ok(perm) = ProtoScreenPermission::decode(body) {
                        println!(
                            "<- mirror permission state={} session={}",
                            perm.permission_state, perm.session_id
                        );
                        match perm.permission_state {
                            3 => on_state(MirrorStateEvent::AwaitingPhoneConfirmation),
                            2 | 4 => {
                                return Err("phone denied mirror permission".into());
                            }
                            _ => {}
                        }
                    }
                }
                MSG_SIMPLE_EVENT => {
                    if let Ok(ev) = ProtoSimpleEvent::decode(body) {
                        println!(
                            "<- mirror simple event={} str={:?} u32={}",
                            ev.event, ev.v_str, ev.v_uint32
                        );
                    }
                }
                other => {
                    println!(
                        "<- mirror control message type={other} ({} bytes)",
                        body.len()
                    );
                }
            }
        }

        if let Some(rx) = input_rx {
            while let Ok(cmd) = rx.try_recv() {
                dispatch_input(&mut channel, active_session_id, active_screen_id, &cmd)?;
            }
        }
    }

    if let Some(s) = rtsp_stop {
        s.store(true, Ordering::Relaxed);
    }
    if let Some(h) = rtsp_handle {
        let _ = h.join();
    }
    // Politely close remote mirror screen and flush KCP before tearing down the channel.
    let close_action = ProtoScreenAction {
        session_id: active_session_id,
        screen_id: active_screen_id,
        action: ScreenActionKind::CloseScreen as u32,
        ..ProtoScreenAction::default()
    };
    let _ = send_control(&mut channel, MSG_SCREEN_ACTION, &close_action.encode());
    for _ in 0..6 {
        let _ = channel.poll_raw();
        std::thread::sleep(Duration::from_millis(25));
    }
    Ok(())
}

fn fresh_session_id() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(1, |d| u64::try_from(d.as_millis()).unwrap_or(1))
        .max(1)
}

fn send_control(
    channel: &mut ChannelClient,
    msg_type: u8,
    protobuf: &[u8],
) -> Result<(), Box<dyn std::error::Error>> {
    let env = wire::encode_envelope(msg_type, protobuf);
    channel.send_express(&env)
}

fn dispatch_input(
    channel: &mut ChannelClient,
    session_id: u64,
    screen_id: u32,
    cmd: &MirrorInputCommand,
) -> Result<(), Box<dyn std::error::Error>> {
    match cmd {
        MirrorInputCommand::Mouse {
            action,
            x,
            y,
            scroll_delta,
        } => {
            let msg = ProtoMouse {
                session_id,
                screen_id,
                action: *action,
                state: 0,
                x: *x,
                y: *y,
                scroll_delta: *scroll_delta,
                event_time: crate::now_millis(),
            };
            send_control(channel, MSG_MOUSE, &msg.encode())
        }
        MirrorInputCommand::Touch { action, x, y } => {
            let msg = ProtoFinger::single(session_id, screen_id, *action, *x, *y);
            send_control(channel, MSG_FINGER, &msg.encode())
        }
        MirrorInputCommand::Command { command_type, down } => {
            let msg = ProtoCommand {
                screen_id,
                down: *down,
                command_type: *command_type,
            };
            send_control(channel, MSG_COMMAND, &msg.encode())
        }
        MirrorInputCommand::Key {
            code,
            meta,
            down,
            text,
        } => {
            let msg = ProtoKeyboard {
                session_id,
                screen_id,
                key_event: (*code != 0).then_some(ProtoKeyEvent {
                    code: *code,
                    meta_info: *meta,
                    down: *down,
                }),
                text: text.clone(),
                is_android_key: *code != 0,
            };
            send_control(channel, MSG_KEYBOARD, &msg.encode())
        }
    }
}
