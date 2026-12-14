//! Root panel view: service switches, live log and the in-app QR login.
//!
//! UI pieces come from `crate::ui`; this module holds the state, the
//! in-process service handle and the login flow wiring.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use gpui::{
    Animation, AnimationExt, Context, InteractiveElement, IntoElement, ParentElement, Render,
    SharedString, StatefulInteractiveElement, Styled, Timer, Window, div, ease_out_quint, px,
};

use mc_clipboard::pasteboard::{Pasteboard, SystemPasteboard};

use crate::login::{self, LoginEvent, QrMatrix};
use crate::service::{Service, ServiceEvent};
use crate::settings::Settings;
use crate::ui::{self, argb, opaque};

/// GitHub repository shown in the About card.
const REPO_URL: &str = "https://github.com/CakeAL/mi-connect-lite";

/// Which tab of the main window is showing.
///
/// Mirrors the macOS app's four sections so the two shells present the same
/// information architecture; only the visual language differs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tab {
    /// Discovery, sending and the transfer history.
    Share,
    /// Cross-device clipboard.
    Clipboard,
    /// Xiaomi account management.
    Account,
    /// Advertised name, inbox directory and behaviour switches.
    Settings,
}

impl Tab {
    /// Index into the tab strip.
    const fn index(self) -> u8 {
        match self {
            Self::Share => 0,
            Self::Clipboard => 1,
            Self::Account => 2,
            Self::Settings => 3,
        }
    }
}

/// Direction of a completed transfer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Direction {
    /// The phone sent this to us.
    Inbound,
    /// We sent this to the phone.
    Outbound,
}

/// One row of the transfer history.
#[derive(Debug, Clone)]
struct Transfer {
    direction: Direction,
    name: String,
    size: String,
    /// Peer the files went to, for outbound rows.
    peer: Option<String>,
}

/// A nearby phone the user can send to.
type Peer = crate::service::Discovered;

/// Receiver state as the panel shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Status {
    /// Not running.
    Stopped,
    /// Running and listening on the given port.
    Running(u16),
}

/// Login screen state.
#[derive(Debug, Clone)]
enum LoginView {
    /// No login in flight.
    Idle,
    /// QR code is on screen waiting for the phone.
    Waiting {
        /// Rasterised code.
        matrix: QrMatrix,
        /// Prompt from Passport.
        tips: String,
    },
    /// Signed in.
    Done,
    /// Could not sign in.
    Failed,
}

/// A Win11 InfoBar message, replaced by the next one and dismissed by the
/// user (or on its own for routine success, which only needs a moment).
#[derive(Debug, Clone)]
struct Banner {
    severity: ui::Severity,
    title: Option<String>,
    message: String,
    /// When set, the bar clears itself once this instant has passed.
    expires: Option<Instant>,
}

impl Banner {
    /// A success bar that clears itself after a short while.
    fn transient(title: &str, message: impl Into<String>) -> Self {
        Self {
            severity: ui::Severity::Success,
            title: Some(title.to_owned()),
            message: message.into(),
            expires: Some(Instant::now() + Duration::from_secs(8)),
        }
    }

    /// An error bar that stays until dismissed.
    fn error(message: impl Into<String>) -> Self {
        Self {
            severity: ui::Severity::Error,
            title: None,
            message: message.into(),
            expires: None,
        }
    }

    /// Whether the bar has outlived its own deadline.
    fn expired(&self) -> bool {
        self.expires
            .is_some_and(|deadline| Instant::now() >= deadline)
    }
}

/// Lock-screen notification subscription state, mirrored from the receiver.
#[derive(Debug, Clone, Default)]
struct NotificationSync {
    state: String,
    subscribed_count: usize,
    message: String,
}

impl NotificationSync {
    /// One-line status for the settings page.
    fn summary(&self) -> String {
        match self.state.as_str() {
            "active" => format!("已订阅手机上 {} 个应用的通知", self.subscribed_count),
            "awaiting_phone_permission" => {
                let _ = &self.message;
                "请在手机上点击「允许」以开启通知同步".to_owned()
            }
            "switch_off" => "手机端的跨设备通知开关未开启".to_owned(),
            "waiting_mesh" | "subscribing" => "正在等待同账号手机上线…".to_owned(),
            "error" => format!("同步失败：{}", self.message),
            _ => "开启后，同账号手机锁屏时收到的通知会显示为 Windows 通知".to_owned(),
        }
    }
}

/// Formats a byte count for display (e.g. `1.4 MB`).
fn format_bytes(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    let value = bytes as f64;
    if value < KIB {
        format!("{bytes} B")
    } else if value < KIB * KIB {
        format!("{:.1} KB", value / KIB)
    } else if value < KIB * KIB * KIB {
        format!("{:.1} MB", value / (KIB * KIB))
    } else {
        format!("{:.2} GB", value / (KIB * KIB * KIB))
    }
}

/// One line in the activity log.
#[derive(Debug, Clone)]
struct LogEntry {
    level: ui::LogLevel,
    message: String,
}

impl LogEntry {
    fn info(message: impl Into<String>) -> Self {
        Self {
            level: ui::LogLevel::Info,
            message: message.into(),
        }
    }
    fn success(message: impl Into<String>) -> Self {
        Self {
            level: ui::LogLevel::Success,
            message: message.into(),
        }
    }
    fn warn(message: impl Into<String>) -> Self {
        Self {
            level: ui::LogLevel::Warn,
            message: message.into(),
        }
    }
    fn error(message: impl Into<String>) -> Self {
        Self {
            level: ui::LogLevel::Error,
            message: message.into(),
        }
    }
}

/// Result of the background folder picker, consumed by the poll loop.
static PICK_RESULT: Mutex<Option<Option<String>>> = Mutex::new(None);
/// Whether a fresh picker result is waiting for the main loop.
static PICK_DONE: AtomicBool = AtomicBool::new(false);
/// Result of the background file picker (empty when cancelled).
static FILES_RESULT: Mutex<Option<Vec<std::path::PathBuf>>> = Mutex::new(None);
/// Whether a fresh file-picker result is waiting for the main loop.
static FILES_DONE: AtomicBool = AtomicBool::new(false);

/// Panel view model.
pub struct RootView {
    appearance: gpui::WindowAppearance,
    settings: Settings,
    service: Service,
    status: Status,
    log: Vec<LogEntry>,
    login: LoginView,
    login_events: Arc<Mutex<Vec<(usize, LoginEvent)>>>,
    login_generation: usize,
    login_in_flight: bool,
    /// Masked account display name once signed in; `None` when signed out.
    account_name: Option<String>,
    /// Which tab is showing.
    tab: Tab,
    /// Transfers completed since the panel opened, newest first.
    transfers: Vec<Transfer>,
    /// Peers seen since the receiver started.
    peers: Vec<Peer>,
    /// DID the receiver is advertising, when running.
    did: String,
    /// Account hash the receiver advertises with, when signed in.
    account_hash: String,
    /// Files picked for the next send, empty until the user chooses some.
    picked: Vec<std::path::PathBuf>,
    /// Human-readable label of the outgoing files, for the history row.
    pending_send_name: String,
    /// While an mDNS discovery round is running.
    discovering: bool,
    /// While files from Explorer are being dragged over the send box.
    drag_hover: bool,
    /// Hover flags for Fluent fade transitions, keyed by element name.
    hovered: std::cell::RefCell<std::collections::HashMap<String, ui::HoverFlag>>,

    /// The tab that was selected before the current one; the navigation
    /// indicator slides from here to `tab`.
    tab_previous: Tab,
    /// Bumped on every tab switch so the page transition replays.
    tab_epoch: usize,
    /// Whether the log drawer at the bottom is expanded.
    log_open: bool,
    /// Set while the pointer is over the close button (drives the white glyph).
    close_hovered: bool,
    /// Bumped every time the panel is revealed, so the fade-in replays.
    reveal_epoch: usize,
    /// The InfoBar under the tabs, when there is something to say.
    banner: Option<Banner>,
    /// Notification subscription state reported by the receiver.
    notification_sync: NotificationSync,
}

impl RootView {
    /// Builds the panel, starts the receiver if configured, and polls events.
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let appearance = cx.window_appearance();
        let settings = Settings::load();
        let service = Service::new();
        let log = vec![LogEntry::info("面板已就绪，点击开关启动互传")];
        // The Run key is the truth for "start with Windows"; the JSON copy
        // only remembers what the toggle last showed.
        let launch_at_login = crate::autostart::is_enabled();
        let autostart = settings.autostart_service;
        let mut view = Self {
            appearance,
            close_hovered: false,
            reveal_epoch: 0,
            settings: Settings {
                launch_at_login,
                ..settings
            },
            service,
            status: Status::Stopped,
            log,
            login: LoginView::Idle,
            login_events: Arc::new(Mutex::new(Vec::new())),
            login_generation: 0,
            login_in_flight: false,
            account_name: login::masked_account_name(),
            tab: Tab::Share,
            transfers: Vec::new(),
            peers: Vec::new(),
            did: String::new(),
            account_hash: String::new(),
            picked: Vec::new(),
            pending_send_name: String::new(),
            discovering: false,
            drag_hover: false,
            hovered: std::cell::RefCell::new(std::collections::HashMap::new()),
            tab_previous: Tab::Share,
            tab_epoch: 0,
            log_open: false,
            banner: None,
            notification_sync: NotificationSync::default(),
        };
        if autostart {
            view.start_service();
        }

        cx.observe_window_appearance(window, |this, _window, cx| {
            this.appearance = cx.window_appearance();
            cx.notify();
        })
        .detach();

        view.spawn_poller(cx);
        view
    }

    /// Background poll loop that folds worker events into the view.
    fn spawn_poller(&self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                Timer::after(Duration::from_millis(150)).await;
                let _ = this.update(cx, |view, cx| {
                    let mut changed = view.poll();
                    if crate::tray::take_show_request() {
                        // Position and size the window *before* it becomes
                        // visible: showing it first paints one frame at the
                        // creation position and then jumps (a visible flicker).
                        crate::tray::position_panel_near(crate::tray::take_click_point());
                        crate::tray::show_panel_via_existing();
                        view.reveal_epoch = view.reveal_epoch.wrapping_add(1);
                        changed = true;
                    }
                    if changed {
                        cx.notify();
                    }
                });
            }
        })
        .detach();
    }

    /// Starts the receiver with the current settings, logging the outcome.
    fn start_service(&mut self) {
        match self.service.start(
            &self.settings.device_name,
            self.settings.inbox_dir(),
            self.settings.clipboard,
            self.settings.listen_port,
            self.settings.notification_sync,
        ) {
            Ok(()) => self.log.push(LogEntry::info("正在启动互传接收服务…")),
            Err(error) => self.log.push(LogEntry::error(format!("启动失败：{error}"))),
        }
    }

    /// Folds pending worker events into the view; returns whether it changed.
    fn poll(&mut self) -> bool {
        let mut changed = false;
        if self.banner.as_ref().is_some_and(Banner::expired) {
            self.banner = None;
            changed = true;
        }
        if PICK_DONE.swap(false, std::sync::atomic::Ordering::SeqCst) {
            let picked = PICK_RESULT.lock().ok().and_then(|mut guard| guard.take());
            match picked {
                Some(Some(dir)) => {
                    self.settings.inbox_dir = Some(dir.clone());
                    self.settings.save();
                    self.log
                        .push(LogEntry::success(format!("接收目录已改为 {dir}")));
                    // Deliberately NOT restarting the receiver: the phone
                    // keeps dialling the port it discovered, so a restart drops
                    // its next share. The inbox path is only read when a file
                    // lands, so persisting it is enough.
                    changed = true;
                }
                Some(None) => {
                    self.log.push(LogEntry::warn("已取消选择接收目录"));
                    changed = true;
                }
                None => {}
            }
        }
        if FILES_DONE.swap(false, std::sync::atomic::Ordering::SeqCst) {
            let picked = FILES_RESULT.lock().ok().and_then(|mut guard| guard.take());
            if let Some(picked) = picked
                && !picked.is_empty()
            {
                self.picked = picked;
                self.log.push(LogEntry::info(format!(
                    "已选择 {} 个文件，点击附近设备发送",
                    self.picked.len()
                )));
                changed = true;
            }
        }
        for event in self.service.drain() {
            changed = true;
            match event {
                ServiceEvent::Started {
                    port,
                    did,
                    account_hash,
                } => {
                    self.status = Status::Running(port);
                    self.did = did;
                    self.account_hash = account_hash;
                    // The identity is registered by now, so the device list
                    // can fill itself in without waiting for a click.
                    if self.service.discover() {
                        self.discovering = true;
                    }
                    self.log
                        .push(LogEntry::success(format!("服务已启动，UDP 端口 {port}")));
                }
                ServiceEvent::Stopped => {
                    self.status = Status::Stopped;
                    self.peers.clear();
                    self.discovering = false;
                    self.did.clear();
                    self.account_hash.clear();
                    self.notification_sync = NotificationSync::default();
                    self.log.push(LogEntry::warn("服务已停止"));
                }
                ServiceEvent::FileReceived { name, bytes } => {
                    let size = format_bytes(bytes);
                    self.transfers.insert(
                        0,
                        Transfer {
                            direction: Direction::Inbound,
                            name: name.clone(),
                            size: size.clone(),
                            peer: None,
                        },
                    );
                    self.transfers.truncate(50);
                    self.log
                        .push(LogEntry::success(format!("已接收 {name}（{size}）")));
                    self.banner = Some(Banner::transient(
                        "已接收文件",
                        format!("{name} · {size}，已保存到接收目录"),
                    ));
                    // Windows notification so a transfer is visible even when
                    // the panel is hidden in the tray.
                    crate::tray::notify("已接收文件", &format!("{name} · {}", format_bytes(bytes)));
                }
                ServiceEvent::PeerConnected {
                    did, same_account, ..
                } => {
                    // Passive link events only annotate the log; the device
                    // list itself comes from active mDNS discovery, which
                    // knows the model name and the address to send to.
                    self.log.push(LogEntry::info(format!(
                        "设备已连接：{did}{}",
                        if same_account { "（同账号）" } else { "" }
                    )));
                }
                ServiceEvent::PeerDisconnected { did } => {
                    self.log.push(LogEntry::info(format!("设备已断开：{did}")));
                }
                ServiceEvent::PeersDiscovered { peers } => {
                    let count = peers.len();
                    self.peers = peers;
                    self.discovering = false;
                    self.log
                        .push(LogEntry::info(format!("发现 {count} 台附近设备")));
                }
                ServiceEvent::SendFinished { files, bytes, peer } => {
                    let size = format_bytes(bytes);
                    let label = if files == 1 {
                        self.pending_send_name.clone()
                    } else {
                        format!("{files} 个文件")
                    };
                    self.transfers.insert(
                        0,
                        Transfer {
                            direction: Direction::Outbound,
                            name: label.clone(),
                            size: size.clone(),
                            peer: Some(peer.clone()),
                        },
                    );
                    self.transfers.truncate(50);
                    self.pending_send_name.clear();
                    self.banner = Some(Banner::transient(
                        "已发送",
                        format!("{label} → {peer} · {size}"),
                    ));
                    self.log.push(LogEntry::success(format!(
                        "已发送 {label} 到 {peer}（{size}）"
                    )));
                }
                ServiceEvent::SendFailed(error) => {
                    self.pending_send_name.clear();
                    self.banner = Some(Banner::error(error.clone()));
                    self.log.push(LogEntry::error(error));
                }
                ServiceEvent::PhoneNotification {
                    app_name,
                    device_name,
                    title,
                    content,
                    verify_code,
                } => {
                    let copied = verify_code.as_deref().and_then(|code| {
                        SystemPasteboard::new()
                            .write_text_local_only(code)
                            .ok()
                            .map(|()| code)
                    });
                    // The toast names the app first, like a phone does; the
                    // body carries the title when there is one.
                    let toast_title = if device_name.is_empty() {
                        app_name.clone()
                    } else {
                        format!("{app_name} · {device_name}")
                    };
                    let mut toast_body = if title.is_empty() {
                        content.clone()
                    } else {
                        format!("{title}\n{content}")
                    };
                    if let Some(code) = copied {
                        toast_body.push_str(&format!("\n验证码 {code} 已复制到剪贴板"));
                        self.banner = Some(Banner::transient(
                            &app_name,
                            format!("验证码 {code} 已复制到剪贴板"),
                        ));
                    }
                    crate::tray::notify(&toast_title, &toast_body);
                    self.log.push(LogEntry::info(format!(
                        "手机通知：{app_name} {title}{}",
                        if copied.is_some() {
                            "（验证码已复制）"
                        } else {
                            ""
                        }
                    )));
                }
                ServiceEvent::NotificationSync {
                    state,
                    subscribed_count,
                    message,
                } => {
                    if state == "awaiting_phone_permission" {
                        self.banner = Some(Banner {
                            severity: ui::Severity::Warning,
                            title: Some("等待手机授权".to_owned()),
                            message: message.clone(),
                            expires: None,
                        });
                    }
                    self.notification_sync = NotificationSync {
                        state,
                        subscribed_count,
                        message,
                    };
                }
                ServiceEvent::Log(line) => self.log.push(LogEntry::info(line)),
            }
        }
        let events = self
            .login_events
            .lock()
            .map(|mut queue| std::mem::take(&mut *queue))
            .unwrap_or_default();
        for (generation, event) in events {
            if generation != self.login_generation {
                continue; // stale poll thread (cancelled / retried)
            }
            changed = true;
            match event {
                LoginEvent::Qr { matrix, tips } => {
                    self.login = LoginView::Waiting { matrix, tips };
                }
                LoginEvent::Enrolling => {
                    self.log
                        .push(LogEntry::info("正在签发小米证书（Cert2/Cert3）…"));
                }
                LoginEvent::Done { user, did } => {
                    self.login_in_flight = false;
                    self.login = LoginView::Done;
                    self.account_name = Some(user.clone());

                    self.log
                        .push(LogEntry::success(format!("登录成功：{user}，设备号 {did}")));
                    self.banner = Some(Banner::transient(
                        "登录成功",
                        format!("{user}，设备号 {did}，正在重启服务…"),
                    ));
                    self.restart_service();
                }
                LoginEvent::Failed(error) => {
                    self.login = LoginView::Failed;
                    self.login_in_flight = false;
                    self.banner = Some(Banner::error(format!("登录失败：{error}")));
                    self.log.push(LogEntry::error(format!("登录失败：{error}")));
                }
            }
        }
        if self.log.len() > 200 {
            let drop = self.log.len() - 200;
            self.log.drain(0..drop);
        }
        changed
    }

    /// Starts the QR login worker (ignored while one is already running).
    fn begin_login(&mut self) {
        if self.login_in_flight {
            return;
        }
        if let Ok(mut queue) = self.login_events.lock() {
            queue.clear();
        }
        self.login_generation += 1;
        self.login_in_flight = true;
        self.login = LoginView::Idle;
        login::start(
            Arc::clone(&self.login_events),
            self.login_generation,
            Arc::new(|| {}),
        );
    }

    /// Toggles the receiver.
    fn toggle_service(&mut self) {
        if self.service.is_running() {
            self.service.stop();
            self.status = Status::Stopped;
            self.log.push(LogEntry::info("正在停止服务…"));
        } else {
            self.start_service();
        }
    }

    /// Flips the clipboard switch and restarts the receiver.
    fn toggle_clipboard(&mut self) {
        self.settings.clipboard = !self.settings.clipboard;
        self.settings.save();
        self.log.push(LogEntry::info(format!(
            "跨设备剪贴板已{}",
            if self.settings.clipboard {
                "开启"
            } else {
                "关闭"
            }
        )));
        self.restart_service();
    }

    /// Toggles lock-screen notification sync on the running receiver.
    ///
    /// A runtime command rather than a restart: the phone keeps its mesh
    /// link, so turning the feature on or off does not drop a share.
    fn toggle_notification_sync(&mut self) {
        self.settings.notification_sync = !self.settings.notification_sync;
        self.settings.save();
        let enabled = self.settings.notification_sync;
        if self.service.is_running() && !self.service.set_notification_sync(enabled) {
            self.log
                .push(LogEntry::warn("通知同步设置未能即时生效，请重启服务"));
        } else if !self.service.is_running() {
            self.log
                .push(LogEntry::info("通知同步设置将在服务启动后生效"));
        }
        self.notification_sync = NotificationSync {
            state: if enabled { "waiting_mesh" } else { "disabled" }.to_owned(),
            ..NotificationSync::default()
        };
        self.log.push(LogEntry::info(format!(
            "手机锁屏通知同步已{}",
            if enabled { "开启" } else { "关闭" }
        )));
    }

    /// Restarts the receiver so fresh settings take effect.
    fn restart_service(&mut self) {
        if self.service.is_running() {
            self.service.stop();
        }
        self.start_service();
    }

    /// Signs out: drops the Passport credentials and the device certificate
    /// bundle, then restarts the receiver in anonymous (no-account) mode.
    fn sign_out(&mut self) {
        let _ = std::fs::remove_file(mc_identity::account::StoredAccount::default_path());
        let _ = std::fs::remove_file(mc_identity::cloud_cert::IdentityCertBundle::default_path());
        self.account_name = None;

        self.restart_service();
        self.log
            .push(LogEntry::info("已退出小米账号，回到无账号广播"));
    }

    /// Opens the inbox folder in Explorer.
    fn open_inbox(&mut self) {
        let dir = self.settings.inbox_dir();
        let _ = std::fs::create_dir_all(&dir);
        let _ = std::process::Command::new("explorer").arg(&dir).spawn();
    }

    /// Opens a path or URL with its default handler, without a console window.
    fn open_external(target: &str) {
        let _ = std::process::Command::new("rundll32")
            .args(["url.dll,FileProtocolHandler", target])
            .spawn();
    }

    /// Opens the notification subscription list in the default JSON editor.
    fn open_notification_config(&mut self) {
        let path = mc_daemon::receive_probe::notification_config_path();
        if !path.exists() {
            self.log.push(LogEntry::warn(
                "订阅名单尚未生成：请先开启「同步手机锁屏通知」",
            ));
            return;
        }
        Self::open_external(&path.to_string_lossy());
    }

    /// Asks the receiver to re-read the subscription list.
    fn reload_notification_config(&mut self) {
        if self.service.reload_notification_config() {
            self.log.push(LogEntry::info("已重新加载通知订阅名单"));
        } else {
            self.log
                .push(LogEntry::warn("服务未运行，重新加载名单未生效"));
        }
    }

    /// Applies the "start with Windows" preference to the HKCU Run key.
    fn set_launch_at_login(&mut self, enabled: bool) {
        self.settings.launch_at_login = enabled;
        self.settings.save();
        match crate::autostart::set_launch_at_login(enabled) {
            Ok(()) => self.log.push(LogEntry::info(if enabled {
                "已设置登录时自动启动"
            } else {
                "已取消登录时自动启动"
            })),
            Err(error) => {
                self.log
                    .push(LogEntry::error(format!("设置自动启动失败：{error}")));
            }
        }
    }

    /// The shared titlebar strip (from `ui`), fed with live status.
    fn render_titlebar(&self, p: &ui::Palette, cx: &mut Context<Self>) -> gpui::AnyElement {
        let status = match self.status {
            Status::Running(port) => format!("运行中 · UDP {port}"),
            Status::Stopped => "未运行".to_owned(),
        };
        let running = self.service.is_running();

        let on_close_hover = cx.listener(|this, hovered: &bool, _window, cx| {
            if this.close_hovered != *hovered {
                this.close_hovered = *hovered;
                cx.notify();
            }
        });
        ui::titlebar(&status, running, p, self.close_hovered, on_close_hover)
    }

    /// Renders the QR waiting screen.
    fn render_login(
        &self,
        p: &ui::Palette,
        matrix: &QrMatrix,
        tips: &str,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let cell = px(4.);
        let rows: Vec<_> = (0..matrix.width)
            .map(|y| {
                let row: Vec<_> = (0..matrix.width)
                    .map(|x| {
                        // Pure black on pure white regardless of the theme:
                        // a QR code is read by the phone's camera, not the user.
                        div()
                            .w(cell)
                            .h(cell)
                            .flex_shrink_0()
                            .bg(opaque(if matrix.row(y)[x] {
                                0x00_00_00
                            } else {
                                0xFF_FF_FF
                            }))
                    })
                    .collect();
                div().flex().flex_row().children(row)
            })
            .collect();
        let cancel = cx.listener(|this, _, _window, cx| {
            this.login_generation += 1; // stale poll results are dropped
            this.login_in_flight = false;
            this.login = LoginView::Idle;
            cx.notify();
        });
        let steps = [
            "打开手机「设置 → 小米账号」",
            "点右上角「扫一扫」",
            "扫描本窗口的二维码",
            "手机点「确认登录」",
        ];
        div()
            .size_full()
            .bg(argb(p.bg))
            .text_color(argb(p.text))
            .flex()
            .flex_col()
            .child(self.render_titlebar(p, cx))
            .child(
                div()
                    .flex_1()
                    .min_h(px(0.))
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(10.))
                    .pt(px(16.))
                    .px(px(ui::PAGE_PAD))
                    .child(
                        div()
                            .text_size(px(ui::SUBTITLE.size))
                            .line_height(px(ui::SUBTITLE.line))
                            .font_weight(ui::SUBTITLE.weight)
                            .child("扫码登录小米账号"),
                    )
                    .child(
                        // The code sits on a true white card in both themes.
                        div()
                            .p(px(8.))
                            .rounded(px(8.))
                            .bg(opaque(0xFF_FF_FF))
                            .border_1()
                            .border_color(argb(p.card_stroke))
                            .flex()
                            .flex_col()
                            .children(rows)
                            .with_animation(
                                ("qr-card", self.login_generation),
                                Animation::new(Duration::from_millis(220))
                                    .with_easing(ease_out_quint()),
                                |el, delta| el.opacity(delta),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(ui::CAPTION.size))
                            .line_height(px(ui::CAPTION.line))
                            .text_color(argb(p.text_secondary))
                            .text_center()
                            .max_w(px(320.))
                            .child(tips.to_owned()),
                    )
                    .child(ui::step_list(&steps, p)),
            )
            .child(
                div()
                    .px(px(ui::PAGE_PAD))
                    .pb(px(ui::PAGE_PAD))
                    .pt(px(8.))
                    .flex()
                    .flex_row()
                    .justify_center()
                    .child(ui::button(
                        "cancel-login",
                        "取消登录",
                        ui::ButtonVariant::Standard,
                        p,
                        cancel,
                    )),
            )
            .into_any_element()
    }

    /// The header card shared by every tab: brand, status, DID and start/stop.
    fn render_header(&self, p: &ui::Palette, cx: &mut Context<Self>) -> gpui::AnyElement {
        let running = self.status != Status::Stopped;
        let detail = match self.status {
            Status::Running(port) => {
                let account = if self.account_hash.is_empty() || self.account_hash == "0000" {
                    "未登录".to_owned()
                } else {
                    format!("账号 {}", self.account_hash.to_uppercase())
                };
                let did = if self.did.is_empty() {
                    "—".to_owned()
                } else {
                    self.did.clone()
                };
                format!("DID {did} · 端口 {port} · {account}")
            }
            Status::Stopped => "接收服务未运行".to_owned(),
        };
        let on_action = cx.listener(|this, _, _window, cx| {
            this.toggle_service();
            cx.notify();
        });
        ui::status_header(
            &self.settings.device_name,
            running,
            &detail,
            running,
            p,
            on_action,
        )
    }

    /// Tab: 互传 — nearby devices, sending, transfer history.
    fn render_share(&self, p: &ui::Palette, cx: &mut Context<Self>) -> gpui::AnyElement {
        let open_inbox = cx.listener(|this, _, _window, cx| {
            this.open_inbox();
            let _ = cx;
        });
        let refresh = cx.listener(|this, _, _window, cx| {
            // One discovery round per click; `discovering` clears when the
            // result arrives so the list can show a busy state.
            if this.discovering || !this.service.discover() {
                return;
            }
            this.discovering = true;
            cx.notify();
        });
        let pick_files = cx.listener(|this, _, _window, cx| {
            this.pick_files();
            let _ = cx;
        });
        let clear_picked = cx.listener(|this, _, _window, cx| {
            this.picked.clear();
            cx.notify();
        });

        let has_files = !self.picked.is_empty();
        let busy = self.service.is_busy();

        let peer_list: gpui::AnyElement = if self.peers.is_empty() {
            if self.discovering {
                ui::empty_state(
                    ui::Icon::Phone,
                    "正在查找附近的小米设备…",
                    "请确认手机与本机连接同一个 Wi‑Fi",
                    p,
                )
            } else {
                ui::empty_state(
                    ui::Icon::Phone,
                    "未发现附近的小米设备",
                    "请确保手机与本机在同一 Wi‑Fi 下且已亮屏，在手机上打开「小米互传」后点击「刷新」",
                    p,
                )
            }
        } else {
            let cards: Vec<_> = self
                .peers
                .iter()
                .map(|peer| {
                    let target = peer.clone();
                    let send = cx.listener(move |this, _, _window, cx| {
                        this.send_to(target.clone(), cx);
                    });
                    ui::peer_card(
                        ui::PeerCardInfo {
                            did: &peer.did,
                            name: &peer.name,
                            addr: &format!("{}:{}", peer.ip, peer.port),
                            same_account: peer.same_account,
                            enabled: has_files && !busy,
                        },
                        p,
                        (
                            &self.hover_flag_by(&peer.did),
                            self.on_hover_by(&peer.did, cx),
                        ),
                        send,
                    )
                })
                .collect();
            div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .children(cards)
                .into_any_element()
        };

        let transfer_list: gpui::AnyElement = if self.transfers.is_empty() {
            ui::empty_state(
                ui::Icon::History,
                "还没有传输记录",
                "手机发来的文件和本机发出的文件都会显示在这里",
                p,
            )
        } else {
            let rows: Vec<_> = self
                .transfers
                .iter()
                .map(|t| {
                    let inbound = t.direction == Direction::Inbound;
                    let detail = match &t.peer {
                        Some(peer) => format!("已发送至 {peer} · {}", t.size),
                        None => format!("已接收 · {}", t.size),
                    };
                    // Only a received file lives in the inbox, so only that
                    // row gets the "show in Explorer" button.
                    let reveal = inbound.then(|| {
                        Box::new(cx.listener(|this, _, _window, _cx| this.open_inbox()))
                            as ui::ClickHandler
                    });
                    ui::transfer_row(inbound, &t.name, &detail, reveal, p)
                })
                .collect();
            div()
                .flex()
                .flex_col()
                .gap(px(2.))
                .children(rows)
                .into_any_element()
        };

        let picked: Vec<String> = self
            .picked
            .iter()
            .map(|path| {
                path.file_name().map_or_else(
                    || path.to_string_lossy().to_string(),
                    |n| n.to_string_lossy().to_string(),
                )
            })
            .collect();

        // The pick action is the group's primary action (an Accent button);
        // once files are staged it flips to a 清除 link. 刷新 and 打开接收目录
        // are hyperlinks, the way Win11 Settings pairs a group header with
        // secondary actions.
        let pick_action: gpui::AnyElement = if has_files {
            ui::hyperlink_button(
                SharedString::from("clear-picked"),
                Some(ui::Icon::Dismiss),
                "清除",
                true,
                p,
                clear_picked,
            )
        } else {
            ui::button(
                "pick-files",
                "选择文件…",
                ui::ButtonVariant::Accent,
                p,
                pick_files,
            )
        };

        div()
            .id("share-scroll")
            .flex_1()
            .min_h(px(0.))
            .flex()
            .flex_col()
            .gap(px(4.))
            .pt(px(4.))
            .pb(px(ui::PAGE_PAD))
            .px(px(ui::PAGE_PAD))
            .overflow_y_scroll()
            .child(ui::section_header(
                "附近小米设备",
                [ui::hyperlink_button(
                    SharedString::from("refresh-peers"),
                    Some(ui::Icon::ArrowClockwise),
                    if self.discovering {
                        "查找中…"
                    } else {
                        "刷新"
                    },
                    !self.discovering,
                    p,
                    refresh,
                )],
            ))
            .child(peer_list)
            .child(div().h(px(8.)))
            .child(ui::section_header("发送文件", [pick_action]))
            .child(
                div()
                    .id("drop-target")
                    .w_full()
                    // Drop only. Picking is the 选择文件… button in the section
                    // header, so the box does not need to be a second target.
                    // Hover doubles as the drag-over signal: while Explorer drags
                    // across the panel the pointer is over this element, and
                    // gpui delivers no per-move event for external drags.
                    .on_hover(cx.listener(|this, hovered: &bool, _window, cx| {
                        if this.drag_hover != *hovered {
                            this.drag_hover = *hovered;
                            cx.notify();
                        }
                    }))
                    // The platform registers an OLE IDropTarget on the window and
                    // hands the CF_HDROP file list here as ExternalPaths.
                    .on_drop(
                        cx.listener(|this, paths: &gpui::ExternalPaths, _window, cx| {
                            this.drag_hover = false;
                            this.handle_drop(paths.paths(), cx);
                        }),
                    )
                    .child(ui::send_box(&picked, busy, self.drag_hover, p)),
            )
            .child(div().h(px(8.)))
            .child(ui::section_header(
                "传输记录",
                [ui::hyperlink_button(
                    SharedString::from("open-inbox"),
                    Some(ui::Icon::FolderOpen),
                    "打开接收目录",
                    true,
                    p,
                    open_inbox,
                )],
            ))
            .child(transfer_list)
            .into_any_element()
    }

    /// Opens the native multi-file picker; the result lands in `picked` via
    /// the poll loop.
    fn pick_files(&mut self) {
        if self.service.is_busy() {
            return;
        }
        std::thread::spawn(|| {
            let picked = crate::tray::pick_files("选择要发送的文件").unwrap_or_default();
            if let Ok(mut slot) = FILES_RESULT.lock() {
                *slot = Some(picked);
            }
            FILES_DONE.store(true, Ordering::SeqCst);
        });
    }

    /// Returns the hover flag for `key`, creating it on first use.
    ///
    /// `RefCell` so render methods, which only get `&self`, can register new
    /// flags lazily instead of pre-declaring every key.
    fn hover_flag_by(&self, key: &str) -> ui::HoverFlag {
        self.hovered
            .borrow_mut()
            .entry(key.to_owned())
            .or_insert_with(ui::hover_flag)
            .clone()
    }

    /// A listener that mirrors the pointer state into `key`'s hover flag.
    fn on_hover_by(
        &self,
        key: &str,
        cx: &mut Context<Self>,
    ) -> impl Fn(&bool, &mut Window, &mut gpui::App) + 'static {
        let flag = self.hover_flag_by(key);
        cx.listener(move |_, state: &bool, _window, cx| {
            if flag.get() != *state {
                flag.set(*state);
                cx.notify();
            }
        })
    }

    /// Starts an outbound transfer right away.
    ///
    /// Used by drag-and-drop: Explorer hands us paths and a target in one
    /// gesture, so there is no intermediate "picked" state to show.
    fn send_files_now(
        &mut self,
        peer: Peer,
        files: Vec<std::path::PathBuf>,
        cx: &mut Context<Self>,
    ) {
        self.pending_send_name = files
            .first()
            .and_then(|path| path.file_name())
            .map_or_else(|| "文件".to_owned(), |n| n.to_string_lossy().to_string());
        if !self.service.send(&peer, files) {
            self.log
                .push(LogEntry::warn("已有任务正在进行，请稍候再试"));
        } else {
            self.log
                .push(LogEntry::info(format!("正在发送到 {}…", peer.name)));
        }
        cx.notify();
    }

    /// Files dropped on the send box: stage them, and send straight away when
    /// exactly one device is known (the unambiguous case). With several
    /// devices the user picks the target by clicking a card.
    fn handle_drop(&mut self, paths: &[std::path::PathBuf], cx: &mut Context<Self>) {
        self.drag_hover = false;
        let files: Vec<std::path::PathBuf> = paths
            .iter()
            .filter(|path| path.is_file())
            .cloned()
            .collect();
        if files.is_empty() {
            self.log
                .push(LogEntry::warn("拖入的不是文件（暂不支持文件夹）"));
            cx.notify();
            return;
        }
        let count = files.len();
        if self.peers.len() == 1 {
            let peer = self.peers[0].clone();
            self.send_files_now(peer, files, cx);
        } else {
            self.picked = files;
            self.log.push(LogEntry::info(format!(
                "已拖入 {count} 个文件，点击附近设备发送"
            )));
            cx.notify();
        }
    }

    /// Sends the picked files to `peer`.
    ///
    /// The picked list is handed to the worker and cleared here so the send
    /// box empties immediately; a failure is reported through the log.
    fn send_to(&mut self, peer: Peer, cx: &mut Context<Self>) {
        if self.picked.is_empty() {
            self.log.push(LogEntry::warn("请先选择要发送的文件"));
            cx.notify();
            return;
        }
        let files = std::mem::take(&mut self.picked);
        self.pending_send_name = files
            .first()
            .and_then(|path| path.file_name())
            .map_or_else(|| "文件".to_owned(), |n| n.to_string_lossy().to_string());
        if !self.service.send(&peer, files) {
            self.log
                .push(LogEntry::warn("已有任务正在进行，请稍候再试"));
        } else {
            self.log
                .push(LogEntry::info(format!("正在发送到 {}…", peer.name)));
        }
        cx.notify();
    }

    /// Tab: 剪贴板 — the cross-device clipboard switch and its explanation.
    fn render_clipboard(&self, p: &ui::Palette, cx: &mut Context<Self>) -> gpui::AnyElement {
        let on_toggle = cx.listener(|this, _, _window, cx| {
            this.toggle_clipboard();
            cx.notify();
        });
        let note = div()
            .text_size(px(ui::BODY.size))
            .line_height(px(ui::BODY.line))
            .text_color(argb(p.text_secondary))
            .child("密码管理器与标记为敏感的内容不会被同步；手机锁屏通知里的短信验证码只复制到本机，不会回传手机。")
            .into_any_element();
        let divider = div()
            .h(px(1.))
            .w_full()
            .bg(argb(p.divider))
            .into_any_element();
        div()
            .flex_1()
            .min_h(px(0.))
            .flex()
            .flex_col()
            .gap(px(4.))
            .p(px(ui::PAGE_PAD))
            .child(ui::section_header("跨设备剪贴板", []))
            .child(ui::card(
                p,
                [
                    ui::switch_row(
                        "clip-row",
                        "与同账号设备双向同步剪贴板",
                        "复制的内容会同步到已登录同一小米账号的手机，手机复制的内容也会回到本机",
                        self.settings.clipboard,
                        p,
                        on_toggle,
                    ),
                    divider,
                    note,
                ],
            ))
            .into_any_element()
    }

    /// Tab: 账号 — signed in: identity + sign out; signed out: start login.
    fn render_account(&self, p: &ui::Palette, cx: &mut Context<Self>) -> gpui::AnyElement {
        let sign_out = cx.listener(|this, _, _window, cx| {
            this.sign_out();
            cx.notify();
        });
        let login = cx.listener(|this, _, _window, cx| {
            this.begin_login();
            cx.notify();
        });
        let footer = div()
            .flex()
            .flex_row()
            .justify_end()
            .child(match &self.account_name {
                Some(_) => ui::button(
                    "sign-out",
                    "退出登录",
                    ui::ButtonVariant::Critical,
                    p,
                    sign_out,
                ),
                None => ui::button("login", "扫码登录", ui::ButtonVariant::Accent, p, login),
            });
        let body: gpui::AnyElement = match &self.account_name {
            Some(name) => {
                let initial = name
                    .chars()
                    .find(|c| c.is_alphanumeric())
                    .map_or_else(|| "?".to_owned(), |c| c.to_string());
                ui::card(
                    p,
                    [div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(14.))
                        .child(
                            // A PersonPicture-style avatar with the initial.
                            div()
                                .w(px(56.))
                                .h(px(56.))
                                .flex_shrink_0()
                                .rounded_full()
                                .bg(argb(p.accent))
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_size(px(24.))
                                .line_height(px(28.))
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(argb(p.on_accent))
                                .child(initial),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .flex()
                                .flex_col()
                                .gap(px(2.))
                                .child(
                                    div()
                                        .text_size(px(ui::SUBTITLE.size))
                                        .line_height(px(ui::SUBTITLE.line))
                                        .font_weight(ui::SUBTITLE.weight)
                                        .text_ellipsis()
                                        .child(name.clone()),
                                )
                                .child(
                                    div()
                                        .text_size(px(ui::CAPTION.size))
                                        .line_height(px(ui::CAPTION.line))
                                        .text_color(argb(p.text_secondary))
                                        .child("已登录 · 凭据与设备证书保存在本机"),
                                ),
                        )
                        .into_any_element()],
                )
            }
            None => ui::card(
                p,
                [
                    div()
                        .text_size(px(ui::BODY.size))
                        .line_height(px(ui::BODY.line))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .child("未登录小米账号")
                        .into_any_element(),
                    div()
                        .text_size(px(ui::CAPTION.size))
                        .line_height(px(ui::CAPTION.line))
                        .text_color(argb(p.text_secondary))
                        .child("登录后可与同账号手机免确认互传，并同步跨设备剪贴板与锁屏通知。")
                        .into_any_element(),
                ],
            ),
        };
        div()
            .flex_1()
            .min_h(px(0.))
            .flex()
            .flex_col()
            .gap(px(4.))
            .p(px(ui::PAGE_PAD))
            .child(ui::section_header("小米账号", []))
            .child(body)
            .child(div().flex_1())
            .child(footer)
            .into_any_element()
    }

    /// Tab: 设置 — advertised name, inbox directory, behaviour switches and
    /// the about card, grouped into Win11 cards.
    fn render_settings(&self, p: &ui::Palette, cx: &mut Context<Self>) -> gpui::AnyElement {
        let pick_inbox = cx.listener(|_this, _, _window, _cx| {
            std::thread::spawn(|| {
                let picked = crate::tray::pick_folder("选择文件接收目录")
                    .map(|dir| dir.to_string_lossy().into_owned());
                if let Ok(mut slot) = PICK_RESULT.lock() {
                    *slot = Some(picked);
                }
                PICK_DONE.store(true, Ordering::SeqCst);
            });
        });
        let open_inbox = cx.listener(|this, _, _window, cx| {
            this.open_inbox();
            cx.notify();
        });
        let toggle_launch = cx.listener(|this, _, _window, cx| {
            this.set_launch_at_login(!this.settings.launch_at_login);
            cx.notify();
        });
        let toggle_notif = cx.listener(|this, _, _window, cx| {
            this.toggle_notification_sync();
            cx.notify();
        });
        let open_config = cx.listener(|this, _, _window, cx| {
            this.open_notification_config();
            cx.notify();
        });
        let reload_config = cx.listener(|this, _, _window, cx| {
            this.reload_notification_config();
            cx.notify();
        });
        let open_repo = cx.listener(|_this, _, _window, _cx| {
            Self::open_external(REPO_URL);
        });

        let caption = |text: &str, colour| {
            div()
                .text_size(px(ui::CAPTION.size))
                .line_height(px(ui::CAPTION.line))
                .text_color(argb(colour))
                .child(text.to_owned())
                .into_any_element()
        };
        let heading = |text: &str| {
            div()
                .text_size(px(ui::BODY.size))
                .line_height(px(ui::BODY.line))
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .child(text.to_owned())
                .into_any_element()
        };
        let divider = || {
            div()
                .h(px(1.))
                .w_full()
                .bg(argb(p.divider))
                .into_any_element()
        };
        let notif_on = self.settings.notification_sync;

        div()
            .id("settings-scroll")
            .flex_1()
            .min_h(px(0.))
            .flex()
            .flex_col()
            .gap(px(4.))
            .pt(px(4.))
            .pb(px(ui::PAGE_PAD))
            .px(px(ui::PAGE_PAD))
            .overflow_y_scroll()
            .child(ui::section_header("常规", []))
            .child(ui::card(
                p,
                [
                    heading("本机广播名称"),
                    caption("手机「小米互传」里显示的本机名称。", p.text_secondary),
                    ui::text_field(&self.settings.device_name, p),
                ],
            ))
            .child(ui::card(
                p,
                [
                    heading("接收目录"),
                    caption("手机发来的文件会自动保存到这里。", p.text_secondary),
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(8.))
                        .child(div().flex_1().min_w(px(0.)).child(ui::text_field(
                            &self.settings.inbox_dir().to_string_lossy(),
                            p,
                        )))
                        // Fit, not Grow: a secondary action should not take half
                        // the row away from the path it acts on.
                        .child(ui::button(
                            "inbox-pick",
                            "更改…",
                            ui::ButtonVariant::Standard,
                            p,
                            pick_inbox,
                        ))
                        .into_any_element(),
                    div()
                        .flex()
                        .flex_row()
                        .justify_end()
                        .child(ui::hyperlink_button(
                            SharedString::from("settings-open-inbox"),
                            Some(ui::Icon::FolderOpen),
                            "打开接收目录",
                            true,
                            p,
                            open_inbox,
                        ))
                        .into_any_element(),
                ],
            ))
            .child(div().h(px(4.)))
            .child(ui::section_header("服务与通知", []))
            .child(ui::card(
                p,
                [
                    ui::switch_row(
                        "launch-at-login",
                        "登录时自动启动",
                        "登录 Windows 时在后台启动 MiConnect Lite（写入当前用户的启动项）",
                        self.settings.launch_at_login,
                        p,
                        toggle_launch,
                    ),
                    divider(),
                    ui::switch_row(
                        "autostart",
                        "启动时自动开启接收服务",
                        "MiConnect Lite 启动后立即广播并接收，不必再点「启动」",
                        self.settings.autostart_service,
                        p,
                        cx.listener(|this, _, _window, cx| {
                            this.settings.autostart_service = !this.settings.autostart_service;
                            this.settings.save();
                            cx.notify();
                        }),
                    ),
                    divider(),
                    ui::switch_row(
                        "notif-sync",
                        "同步手机锁屏通知",
                        "同账号手机锁屏时收到的通知，以 Windows 通知显示（手机需确认授权）",
                        notif_on,
                        p,
                        toggle_notif,
                    ),
                    caption(
                        &self.notification_sync.summary(),
                        if notif_on {
                            p.text_secondary
                        } else {
                            p.text_tertiary
                        },
                    ),
                    div()
                        .flex()
                        .flex_row()
                        .gap(px(4.))
                        .child(ui::hyperlink_button(
                            SharedString::from("notif-open-config"),
                            Some(ui::Icon::FolderOpen),
                            "打开订阅名单 (JSON)",
                            true,
                            p,
                            open_config,
                        ))
                        .child(ui::hyperlink_button(
                            SharedString::from("notif-reload"),
                            Some(ui::Icon::ArrowClockwise),
                            "重新加载名单",
                            true,
                            p,
                            reload_config,
                        ))
                        .into_any_element(),
                ],
            ))
            .child(div().h(px(4.)))
            .child(ui::section_header("关于", []))
            .child(ui::card(
                p,
                [div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(12.))
                    .child(ui::brand_logo(40.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(heading("MiConnect Lite"))
                            .child(caption(
                                &format!(
                                    "版本 {} · 非官方的跨平台互操作客户端",
                                    env!("CARGO_PKG_VERSION")
                                ),
                                p.text_secondary,
                            )),
                    )
                    .child(ui::hyperlink_button(
                        SharedString::from("about-repo"),
                        None,
                        "GitHub",
                        true,
                        p,
                        open_repo,
                    ))
                    .into_any_element()],
            ))
            .into_any_element()
    }

    /// The collapsible log drawer above the status bar.
    fn render_log_drawer(&self, p: &ui::Palette) -> gpui::AnyElement {
        let rows: Vec<_> = self
            .log
            .iter()
            .rev()
            .take(12)
            .map(|entry| ui::log_row(entry.level, &entry.message, p))
            .collect();
        div()
            .max_h(px(190.))
            .flex_shrink_0()
            .px(px(12.))
            .py(px(8.))
            .border_t_1()
            .border_color(argb(p.divider))
            .flex()
            .flex_col()
            .gap(px(4.))
            .children(rows)
            .with_animation(
                ("log-drawer", self.reveal_epoch),
                Animation::new(Duration::from_millis(160)).with_easing(ease_out_quint()),
                |el, delta| el.opacity(delta),
            )
            .into_any_element()
    }
}

impl Render for RootView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = ui::palette(self.appearance);

        // Keep the panel at its design size: Aero Snap (dragging the titlebar
        // to a screen edge) can leave the window stretched, and Win32-side
        // SetWindowPos does not always make gpui re-lay out the content.
        let design = gpui::size(px(ui::PANEL_W), px(ui::PANEL_H));
        if _window.bounds().size != design {
            _window.resize(design);
        }

        if let LoginView::Waiting { matrix, tips } = &self.login {
            let matrix = matrix.clone();
            let tips = tips.clone();
            return self.render_login(p, &matrix, &tips, cx);
        }

        let on_select = cx.listener(|this, index: &u8, _window, cx| {
            let next = match index {
                1 => Tab::Clipboard,
                2 => Tab::Account,
                3 => Tab::Settings,
                _ => Tab::Share,
            };
            if next != this.tab {
                // Remember where the indicator slides from, and bump the
                // epoch so the page fade restarts for the new tab.
                this.tab_previous = this.tab;
                this.tab = next;
                this.tab_epoch = this.tab_epoch.wrapping_add(1);
            }
            cx.notify();
        });
        let dismiss_banner = cx.listener(|this, _, _window, cx| {
            this.banner = None;
            cx.notify();
        });
        let toggle_log = cx.listener(|this, _, _window, cx| {
            this.log_open = !this.log_open;
            cx.notify();
        });
        let quit = cx.listener(|this, _, _window, cx| {
            // Same path as the tray menu's 退出: raise the flag and let the
            // close interceptor wind the receiver down gracefully.
            this.log.push(LogEntry::info("正在退出…"));
            crate::tray::QUIT_REQUESTED.store(true, Ordering::SeqCst);
            cx.notify();
        });

        // A short fade on tab change: Fluent pages cross-fade rather than
        // snapping. The epoch in the animation id restarts it per switch.
        let content = div()
            .flex_1()
            .min_h(px(0.))
            .flex()
            .flex_col()
            .child(match self.tab {
                Tab::Share => self.render_share(p, cx),
                Tab::Clipboard => self.render_clipboard(p, cx),
                Tab::Account => self.render_account(p, cx),
                Tab::Settings => self.render_settings(p, cx),
            })
            .with_animation(
                ("page", self.tab_epoch),
                Animation::new(Duration::from_millis(180)).with_easing(ease_out_quint()),
                |el, delta| el.opacity(delta),
            );

        let banner = self.banner.as_ref().map(|banner| {
            div()
                .px(px(ui::PAGE_PAD))
                .pt(px(4.))
                .pb(px(4.))
                .child(ui::info_bar(
                    banner.severity,
                    banner.title.as_deref(),
                    &banner.message,
                    p,
                    dismiss_banner,
                ))
        });

        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(argb(p.bg))
            .text_color(argb(p.text))
            .child(self.render_titlebar(p, cx))
            .child(div().h(px(1.)).w_full().flex_shrink_0().bg(argb(p.divider)))
            .child(
                div()
                    .px(px(ui::PAGE_PAD))
                    .pt(px(10.))
                    .child(self.render_header(p, cx)),
            )
            // The tab strip's 48px pane already carries the breathing room an
            // extra margin would double.
            .child(div().px(px(ui::PAGE_PAD)).child(ui::segmented(
                self.tab.index(),
                self.tab_previous.index(),
                p,
                move |index, window, cx| on_select(&index, window, cx),
            )))
            .children(banner)
            .child(content)
            .children(if self.log_open {
                vec![self.render_log_drawer(p)]
            } else {
                Vec::new()
            })
            .child(ui::status_bar(
                env!("CARGO_PKG_VERSION"),
                self.log_open,
                p,
                toggle_log,
                quit,
            ))
            .into_any_element()
    }
}
