//! One application display shares the main control channel, but owns its WFD worker.
use super::{
    Arc, AtomicBool, AudioAccessUnit, ChannelClient, Duration, HANDSHAKE_TIMEOUT, Instant,
    MSG_SCREEN_ACTION, MSG_SCREEN_CONFIG_CHANGED, MirrorController, MirrorInputCommand,
    MirrorOptions, MirrorStateEvent, Ordering, ProtoScreenAction, ProtoScreenConfigurationChanged,
    ScreenActionKind, ScreenConfiguration, SocketAddr, VideoAccessUnit, WfdConfig, WfdEvent,
    dispatch_input, fresh_session_id, mpsc, run_wfd_client_with_refresh, send_control,
};
use mc_mirror::wire::{MSG_REQUEST_APP_SCREEN, RequestAppScreen};

pub(super) struct Subscreen {
    session: u64,
    screen: Option<u32>,
    retry_at: Option<Instant>,
    landscape: Option<bool>,
    package: String,
    stop: Arc<AtomicBool>,
    input: mpsc::Receiver<MirrorInputCommand>,
    config: mpsc::Sender<ProtoScreenConfigurationChanged>,
}

impl Drop for Subscreen {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

fn open_request(session: u64, package: &str, width: u32, height: u32) -> (u8, Vec<u8>) {
    if !package.is_empty() {
        return (
            MSG_REQUEST_APP_SCREEN,
            RequestAppScreen::application(package, None, width, height).encode(),
        );
    }
    (
        MSG_SCREEN_ACTION,
        ProtoScreenAction {
            session_id: session,
            action: ScreenActionKind::SwitchTaskToNewScreen as u32,
            width,
            height,
            ..Default::default()
        }
        .encode(),
    )
}

impl Subscreen {
    pub(super) fn poll(
        slot: &mut Option<Self>,
        requests: &mpsc::Receiver<Self>,
        channel: &mut ChannelClient,
        options: &MirrorOptions,
    ) -> Result<(), Box<dyn std::error::Error>> {
        if let Some(child) = slot {
            if child.stop.load(Ordering::Relaxed) {
                if let Some(id) = child.screen {
                    super::set_keyboard_connected(channel, id, false);
                    let close = ProtoScreenAction {
                        session_id: child.session,
                        screen_id: id,
                        action: ScreenActionKind::CloseScreen as u32,
                        ..Default::default()
                    };
                    send_control(channel, MSG_SCREEN_ACTION, &close.encode())?;
                }
                *slot = None;
            } else if let Some(id) = child.screen {
                for cmd in child.input.try_iter().take(64) {
                    if let MirrorInputCommand::ResizeApplication { width, height } = cmd {
                        let (kind, data) = child.resize_request(id, width, height);
                        eprintln!(
                            "-> mirror application resize screen={id} {width}x{height} type={kind}"
                        );
                        send_control(channel, kind, &data)?;
                    } else {
                        dispatch_input(channel, child.session, id, &cmd)?;
                    }
                }
            } else if child.retry_at.is_some_and(|time| Instant::now() >= time) {
                child.retry_at = None;
                child.request_display(channel, options)?;
            }
        }
        if slot.is_none()
            && let Ok(mut child) = requests.try_recv()
            && !child.stop.load(Ordering::Relaxed)
        {
            child.request_display(channel, options)?;
            child.retry_at = Some(Instant::now() + Duration::from_secs(3));
            *slot = Some(child);
        }
        Ok(())
    }

    fn resize_request(&self, id: u32, width: u32, height: u32) -> (u8, Vec<u8>) {
        // Change Android window mode on rotation. Otherwise update only the display
        // canvas, leaving density and the running task alone.
        if self.landscape != Some(width > height) {
            return (
                MSG_REQUEST_APP_SCREEN,
                RequestAppScreen::application(&self.package, Some(id), width, height).encode(),
            );
        }
        let request = ProtoScreenAction {
            session_id: self.session,
            screen_id: id,
            action: ScreenActionKind::Resize as u32,
            width,
            height,
            is_support_display_adjust: true,
            ..Default::default()
        };
        (MSG_SCREEN_ACTION, request.encode())
    }

    fn request_display(
        &self,
        channel: &mut ChannelClient,
        options: &MirrorOptions,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (kind, body) = open_request(
            self.session,
            &self.package,
            options.height.max(options.width),
            options.height.min(options.width),
        );
        eprintln!("-> mirror application request type={kind}");
        send_control(channel, kind, &body)
    }

    pub(super) fn accepts(&self, cfg: &ProtoScreenConfigurationChanged, main_id: u32) -> bool {
        if cfg.screen_id == main_id {
            return false;
        }
        if cfg.screen_id == 0 {
            return cfg.session_id == self.session;
        }
        if let Some(bound) = self.screen {
            return cfg.screen_id == bound;
        }
        // Xiaomi 16 sends a new session (or none) for the sole pending display.
        // Bind only on creation, never on a late focus or hide notification.
        cfg.session_id == self.session
            || (cfg.configuration == ScreenConfiguration::OnCreate as u32
                && u16::try_from(cfg.port).is_ok_and(|port| port != 0))
    }

    pub(super) fn configure(
        &mut self,
        channel: &mut ChannelClient,
        cfg: ProtoScreenConfigurationChanged,
        options: &MirrorOptions,
    ) -> Result<(), Box<dyn std::error::Error>> {
        if cfg.configuration == ScreenConfiguration::OnCreate as u32 && cfg.session_id != 0 {
            self.session = cfg.session_id;
        }
        if cfg.configuration == ScreenConfiguration::PrepareCheck as u32 {
            let prep = ProtoScreenAction {
                session_id: self.session,
                screen_id: cfg.screen_id,
                action: ScreenActionKind::PrepareResult as u32,
                width: options.width,
                height: options.height,
                prepare_result: 1,
                is_support_display_adjust: true,
                ..Default::default()
            };
            send_control(channel, MSG_SCREEN_ACTION, &prep.encode())?;
        }
        if cfg.ack {
            let ack = ProtoScreenConfigurationChanged {
                session_id: self.session,
                screen_id: cfg.screen_id,
                configuration: cfg.configuration,
                ack: true,
                ..Default::default()
            };
            send_control(channel, MSG_SCREEN_CONFIG_CHANGED, &ack.encode())?;
        }
        if cfg.width > 0 && cfg.height > 0 {
            self.landscape = Some(cfg.width > cfg.height);
        }
        if !cfg.app_id.is_empty() {
            self.package.clone_from(&cfg.app_id);
        }
        if cfg.screen_id != 0 {
            if self.screen != Some(cfg.screen_id)
                && cfg.configuration != ScreenConfiguration::OnHide as u32
            {
                super::set_keyboard_connected(channel, cfg.screen_id, true);
            }
            self.screen = Some(cfg.screen_id);
        }
        if cfg.configuration == ScreenConfiguration::OnHide as u32 {
            self.stop.store(true, Ordering::Relaxed);
        } else if let Some(id) = self.screen {
            let mut update = cfg;
            update.screen_id = id;
            let _ = self.config.send(update);
        }
        Ok(())
    }
}

impl MirrorController {
    /// Asks the connected phone to move its current task (empty package) or open a package.
    /// The returned controller owns the callback lifetime and only targets the new display.
    pub fn open_window(
        &self,
        package: String,
        video: impl Fn(VideoAccessUnit) + Send + Sync + 'static,
        audio: impl Fn(AudioAccessUnit) + Send + Sync + 'static,
        state: impl Fn(MirrorStateEvent) + Send + Sync + 'static,
    ) -> Result<Self, String> {
        let requests = self.windows.as_ref().ok_or("请从主投屏窗口打开应用")?;
        let (input_tx, input) = mpsc::channel();
        let (config, rx) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let session = fresh_session_id();
        let child = Subscreen {
            session,
            screen: None,
            retry_at: None,
            landscape: None,
            package,
            stop: stop.clone(),
            input,
            config,
        };
        requests.send(child).map_err(|_| "主投屏已断开")?;
        let peer = self.peer;
        let flag = stop.clone();
        let join = std::thread::Builder::new()
            .name("mcl-app-window".into())
            .spawn(move || {
                let result = stream(peer, &rx, &flag, video, audio, &state);
                eprintln!("<- mirror application ended: {result:?}");
                flag.store(true, Ordering::Relaxed);
                state(MirrorStateEvent::Stopped {
                    reason: result.err().unwrap_or_else(|| "stopped".into()),
                });
            })
            .map_err(|e| {
                stop.store(true, Ordering::Relaxed);
                e.to_string()
            })?;
        Ok(Self {
            stop,
            input_tx,
            join: Some(join),
            windows: None,
            peer,
        })
    }
}

fn stream(
    mut peer: SocketAddr,
    rx: &mpsc::Receiver<ProtoScreenConfigurationChanged>,
    stop: &AtomicBool,
    video: impl Fn(VideoAccessUnit),
    audio: impl Fn(AudioAccessUnit),
    state: &impl Fn(MirrorStateEvent),
) -> Result<(), String> {
    let start = Instant::now();
    let mut cfg = loop {
        if stop.load(Ordering::Relaxed) {
            return Ok(());
        }
        if start.elapsed() > HANDSHAKE_TIMEOUT {
            return Err("未收到应用窗口，请确认手机支持该应用分屏并已授权".into());
        }
        match rx.recv_timeout(Duration::from_millis(50)) {
            Ok(cfg) if cfg.port != 0 => break cfg,
            Err(mpsc::RecvTimeoutError::Disconnected) => return Err("主投屏已断开".into()),
            _ => {}
        }
    };
    peer.set_port(u16::try_from(cfg.port).map_err(|_| "无效视频端口")?);
    state(MirrorStateEvent::Configured {
        session_id: cfg.session_id,
        screen_id: cfg.screen_id,
        width: cfg.width,
        height: cfg.height,
        mirror_port: cfg.port,
        is_landscape: cfg.is_landscape,
    });
    let wfd = WfdConfig {
        server: peer,
        connect_timeout: Duration::from_secs(5),
        prefer_tcp_interleaved: false,
        auth_key: None,
        preferred_video_size: None,
        emit_raw_ts: false,
    };
    let mut last = None;
    run_wfd_client_with_refresh(&wfd, stop, &AtomicBool::new(false), |event| match event {
        WfdEvent::Video(au) => {
            for change in rx.try_iter() {
                if change.width > 0 && change.height > 0 {
                    cfg.width = change.width;
                    cfg.height = change.height;
                }
            }
            let current = (cfg.width, cfg.height, au.codec);
            if last != Some(current) {
                last = Some(current);
                eprintln!(
                    "<- mirror application video {}x{} {:?}",
                    cfg.width, cfg.height, au.codec
                );
                let codec = match au.codec {
                    mc_mirror::ts_demux::VideoCodec::H264 => "h264",
                    mc_mirror::ts_demux::VideoCodec::Hevc => "hevc",
                };
                state(MirrorStateEvent::Streaming {
                    width: cfg.width,
                    height: cfg.height,
                    codec: codec.into(),
                });
            }
            video(au);
        }
        WfdEvent::Audio(au) => audio(au),
        _ => {}
    })
    .map_err(|e| e.to_string())
}

/// Serializable application metadata for the native picker.
#[derive(serde::Serialize)]
pub struct PhoneApp {
    name: String,
    pub(crate) package: String,
    icon: String,
}

/// Queries a phone's recent applications without sending an open-screen action.
pub fn query_recent(options: &MirrorOptions) -> Result<Vec<PhoneApp>, Box<dyn std::error::Error>> {
    use mc_mirror::wire::{MSG_RECENT_APPS, SERVICE_RECENT_APPS, decode_envelope, recent_apps};
    use mc_proto::channel::ChannelPayload;
    let start = Instant::now();
    let deadline = start + Duration::from_secs(6);
    let bundle = options.identity_bundle.as_ref().ok_or("需要同账号认证")?;
    let (mut primary, mut channel, _, tx) = super::negotiate_service_channel(
        options.identity,
        &options.name,
        options.peer,
        SERVICE_RECENT_APPS,
        Some(bundle),
        start,
        deadline,
    )?;
    let result = (|| {
        std::thread::sleep(Duration::from_millis(80));
        send_control(&mut channel, MSG_RECENT_APPS, &[0x10, 1])?;
        while Instant::now() < deadline {
            let _ = primary.tick()?;
            for raw in channel.poll_raw()? {
                let Some(
                    ChannelPayload::Bytes(data) | ChannelPayload::Message { payload: data, .. },
                ) = channel.decode_channel_payload(&raw)?
                else {
                    continue;
                };
                if let Ok((MSG_RECENT_APPS, body)) = decode_envelope(&data) {
                    use base64::{Engine as _, engine::general_purpose::STANDARD};
                    return Ok(recent_apps(body)?
                        .into_iter()
                        .map(|app| PhoneApp {
                            name: app.name,
                            package: app.package,
                            icon: STANDARD.encode(app.icon),
                        })
                        .collect());
                }
            }
        }
        Err("读取手机最近应用超时".into())
    })();
    let _ = primary.send(&mc_proto::announce::build_disconnect(tx));
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn window_actions_and_routing() {
        let (kind, data) = open_request(42, "", 1920, 1080);
        assert_eq!(kind, MSG_SCREEN_ACTION);
        let decoded = ProtoScreenAction::decode(&data).unwrap();
        assert_eq!(decoded.action, 1);
        assert_eq!(decoded.session_id, 42);
        assert_eq!(
            open_request(42, "com.example.app", 1920, 1080).0,
            MSG_REQUEST_APP_SCREEN
        );
        let mut child = Subscreen {
            session: 42,
            screen: Some(9),
            retry_at: None,
            landscape: None,
            package: String::new(),
            stop: Arc::default(),
            input: mpsc::channel().1,
            config: mpsc::channel().0,
        };
        child.landscape = Some(true);
        let (kind, bytes) = child.resize_request(9, 1680, 1040);
        assert_eq!(kind, MSG_SCREEN_ACTION);
        let resize = ProtoScreenAction::decode(&bytes).unwrap();
        assert_eq!(
            (resize.screen_id, resize.width, resize.height),
            (9, 1680, 1040)
        );
        assert_eq!(resize.action, ScreenActionKind::Resize as u32);
        assert_eq!(resize.density, 0);
        assert_eq!(child.resize_request(9, 800, 1200).0, MSG_REQUEST_APP_SCREEN);
        for (session_id, screen_id, expected) in [
            (42, 0, true),
            (42, 9, true),
            (0, 9, true),
            (42, 1, false),
            (41, 1, false),
            (0, 0, false),
        ] {
            assert_eq!(
                child.accepts(
                    &ProtoScreenConfigurationChanged {
                        session_id,
                        screen_id,
                        ..Default::default()
                    },
                    1
                ),
                expected
            );
        }
        child.screen = None;
        let mut cfg = ProtoScreenConfigurationChanged {
            session_id: 0,
            screen_id: 1,
            port: 7237,
            ..Default::default()
        };
        assert!(child.accepts(&cfg, 0));
        cfg.session_id = 77;
        assert!(child.accepts(&cfg, 0));
        cfg.configuration = ScreenConfiguration::OnHide as u32;
        assert!(!child.accepts(&cfg, 0));
        cfg.screen_id = 0;
        cfg.session_id = 42;
        assert!(!child.accepts(&cfg, 0));
    }
}
