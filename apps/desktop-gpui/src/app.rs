//! Root panel view: service switches, live log and the in-app QR login.
//!
//! UI pieces come from `crate::ui`; this module holds the state, the
//! in-process service handle and the login flow wiring.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gpui::{
    Animation, AnimationExt, Context, InteractiveElement, IntoElement, ParentElement, Render,
    StatefulInteractiveElement, Styled, Timer, Window, div, ease_out_quint, px,
};

use crate::login::{self, LoginEvent, QrMatrix};
use crate::service::{Service, ServiceEvent};
use crate::settings::Settings;
use crate::ui::{self, argb};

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

/// Direction of a completed transfer.
///
/// Only inbound exists until the shell can send to the phone; the variant is
/// kept so the history rows stay forward-compatible.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Direction {
    /// The phone sent this to us.
    Inbound,
    /// We sent this to the phone (not yet produced by the Windows shell).
    #[allow(dead_code)]
    Outbound,
}

/// One row of the transfer history.
#[derive(Debug, Clone)]
struct Transfer {
    direction: Direction,
    name: String,
    size: String,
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

    /// The tab that was selected before the current one; the Pivot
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
}

impl RootView {
    /// Builds the panel, starts the receiver if configured, and polls events.
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let appearance = cx.window_appearance();
        let settings = Settings::load();
        let mut service = Service::new();
        let mut log = Vec::new();
        log.push(LogEntry::info("面板已就绪，点击开关启动互传接收"));
        if settings.autostart_service {
            match service.start(
                &settings.device_name,
                settings.inbox_dir(),
                settings.clipboard,
                settings.listen_port,
            ) {
                Ok(()) => log.push(LogEntry::info("正在启动互传接收服务…")),
                Err(error) => log.push(LogEntry::error(format!("启动失败：{error}"))),
            }
        }
        let view = Self {
            appearance,
            close_hovered: false,
            reveal_epoch: 0,
            settings,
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
        };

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

    /// Folds pending worker events into the view; returns whether it changed.
    fn poll(&mut self) -> bool {
        let mut changed = false;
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
                        },
                    );
                    self.transfers.truncate(50);
                    self.log
                        .push(LogEntry::success(format!("已接收 {name}（{size}）")));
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
                            name: format!("{label} → {peer}"),
                            size: size.clone(),
                        },
                    );
                    self.transfers.truncate(50);
                    self.pending_send_name.clear();
                    self.log.push(LogEntry::success(format!(
                        "已发送 {label} 到 {peer}（{size}）"
                    )));
                }
                ServiceEvent::SendFailed(error) => {
                    self.pending_send_name.clear();
                    self.log.push(LogEntry::error(error));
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
                    self.restart_service();
                }
                LoginEvent::Failed(error) => {
                    self.login = LoginView::Failed;
                    self.login_in_flight = false;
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
            match self.service.start(
                &self.settings.device_name,
                self.settings.inbox_dir(),
                self.settings.clipboard,
                self.settings.listen_port,
            ) {
                Ok(()) => self.log.push(LogEntry::info("正在启动互传接收服务…")),
                Err(error) => self.log.push(LogEntry::error(format!("启动失败：{error}"))),
            }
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

    /// Restarts the receiver so fresh settings take effect.
    fn restart_service(&mut self) {
        if self.service.is_running() {
            self.service.stop();
        }
        if let Err(error) = self.service.start(
            &self.settings.device_name,
            self.settings.inbox_dir(),
            self.settings.clipboard,
            self.settings.listen_port,
        ) {
            self.log
                .push(LogEntry::error(format!("服务重启失败：{error}")));
        }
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

    /// A settings-style row with a switch on the right.
    fn switch_row(
        &self,
        id: &'static str,
        title: &str,
        subtitle: &str,
        on: bool,
        p: &ui::Palette,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let svc = id == "svc-row";
        let on_toggle = cx.listener(move |this, _, _window, cx| {
            if svc {
                this.toggle_service();
            } else {
                this.toggle_clipboard();
            }
            cx.notify();
        });
        let _ = on;
        ui::switch_row(id, title, subtitle, on, p, on_toggle)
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
                        div()
                            .w(cell)
                            .h(cell)
                            .flex_shrink_0()
                            .bg(argb(if matrix.row(y)[x] { 0x000000 } else { 0xffffff }))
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
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(10.))
                    .pt(px(8.))
                    .child(
                        div()
                            .p(px(6.))
                            .rounded(px(8.))
                            .bg(argb(p.layer_alt))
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
                            .text_xs()
                            .text_color(argb(p.text_secondary))
                            .max_w(px(300.))
                            .child(tips.to_owned()),
                    )
                    .child(ui::step_list(
                        &[
                            "打开手机「设置 → 小米账号」",
                            "点右上角「扫一扫」",
                            "扫描本窗口的二维码",
                            "手机点「确认登录」",
                        ],
                        p,
                    )),
            )
            .child(
                div()
                    .px(px(14.))
                    .pb(px(14.))
                    .flex()
                    .flex_row()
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
        let action: (&'static str, u32) = if running {
            ("停止", p.critical)
        } else {
            ("启动", p.success)
        };
        let on_action = cx.listener(|this, _, _window, cx| {
            this.toggle_service();
            cx.notify();
        });
        ui::status_header(
            &self.settings.device_name,
            running,
            &detail,
            action,
            p,
            on_action,
        )
    }

    /// Tab: 互传 — nearby devices, sending, transfer history.
    fn render_share(&self, p: &ui::Palette, cx: &mut Context<Self>) -> gpui::AnyElement {
        let open_inbox = cx.listener(|this, _, _window, cx| {
            this.open_inbox();
            cx.notify();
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
            cx.notify();
        });
        let clear_picked = cx.listener(|this, _, _window, cx| {
            this.picked.clear();
            cx.notify();
        });

        let has_files = !self.picked.is_empty();
        let busy = self.service.is_busy();

        let peer_list = if self.peers.is_empty() {
            div()
                .py(px(10.))
                .text_xs()
                .text_color(argb(p.text_secondary))
                .child(if self.discovering {
                    "正在查找附近的小米设备…"
                } else {
                    "尚未发现小米设备：请在手机上打开「小米互传」，然后点右上角「刷新」"
                })
                .into_any_element()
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

        let transfer_list = if self.transfers.is_empty() {
            div()
                .py(px(6.))
                .text_xs()
                .text_color(argb(p.text_secondary))
                .child("本次启动暂无收发记录")
                .into_any_element()
        } else {
            let rows: Vec<_> = self
                .transfers
                .iter()
                .map(|t| ui::transfer_row(t.direction == Direction::Inbound, &t.name, &t.size, p))
                .collect();
            div().flex().flex_col().children(rows).into_any_element()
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

        div()
            .id("share-scroll")
            .flex_1()
            .flex()
            .flex_col()
            .gap(px(12.))
            .p(px(14.))
            .overflow_y_scroll()
            .child(ui::section_header(
                "附近小米设备",
                Some(ui::HeaderAction {
                    icon: Some(ui::Icon::ArrowSync),
                    label: if self.discovering {
                        "查找中…"
                    } else {
                        "刷新"
                    },
                    handler: Box::new(refresh),
                }),
                p,
            ))
            .child(peer_list)
            .child(ui::section_header(
                "发送文件",
                // The pick action lives in the section header, where the macOS
                // app keeps 选择文件… ; once files are staged it flips to 清除.
                Some(ui::HeaderAction {
                    icon: Some(ui::Icon::Add),
                    label: if has_files {
                        "清除"
                    } else {
                        "选择文件…"
                    },
                    handler: if has_files {
                        Box::new(clear_picked)
                    } else {
                        Box::new(pick_files)
                    },
                }),
                p,
            ))
            .child(
                div()
                    .id("drop-target")
                    .w_full()
                    // Drop only. Picking is the 选择文件… link in the section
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
            .child(ui::section_header(
                "传输记录",
                Some(ui::HeaderAction {
                    icon: None,
                    label: "打开接收目录",
                    handler: Box::new(open_inbox),
                }),
                p,
            ))
            .child(transfer_list)
            .into_any_element()
    }

    /// Opens the native multi-file picker; the result lands in `picked` via
    /// the poll loop.
    fn pick_files(&mut self) {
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
        div()
            .flex_1()
            .flex()
            .flex_col()
            .gap(px(10.))
            .p(px(14.))
            .child(ui::section_header("跨设备剪贴板", None, p))
            .child(self.switch_row(
                "clip-row",
                "与同账号设备双向同步剪贴板",
                "复制的内容会同步到已登录同一小米账号的手机，手机复制的内容也会回到本机",
                self.settings.clipboard,
                p,
                cx,
            ))
            .child(
                div()
                    .text_xs()
                    .text_color(argb(p.text_secondary))
                    .child("密码管理器与标记为敏感的内容不会被同步。"),
            )
            .child(div().flex_1())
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
        match &self.account_name {
            Some(name) => {
                let initial = name
                    .chars()
                    .find(|c| c.is_alphanumeric())
                    .map_or_else(|| "?".to_owned(), |c| c.to_string());
                div()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .gap(px(14.))
                    .p(px(14.))
                    .child(ui::section_header("小米账号", None, p))
                    .child(
                        div()
                            .w(px(64.))
                            .h(px(64.))
                            .rounded_full()
                            .bg(argb(p.accent))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_color(argb(p.on_accent))
                            .text_size(px(26.))
                            .child(initial),
                    )
                    .child(div().text_size(px(15.)).child(name.clone()))
                    .child(
                        div()
                            .text_xs()
                            .text_color(argb(p.text_secondary))
                            .child("已登录 · 凭据与设备证书保存在本机"),
                    )
                    .child(div().flex_1())
                    .child(div().flex().flex_row().child(
                        // Signing out deletes the stored credentials, so it reads as a
                        // destructive action.
                        ui::button(
                            "sign-out",
                            "退出登录",
                            ui::ButtonVariant::Critical,
                            p,
                            sign_out,
                        ),
                    ))
                    .into_any_element()
            }
            None => div()
                .flex_1()
                .flex()
                .flex_col()
                .gap(px(14.))
                .p(px(14.))
                .child(ui::section_header("小米账号", None, p))
                .child(
                    div()
                        .text_sm()
                        .text_color(argb(p.text))
                        .child("未登录小米账号"),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(argb(p.text_secondary))
                        .child("登录后可与同账号手机免确认互传，并同步跨设备剪贴板。"),
                )
                .child(div().flex_1())
                .child(div().flex().flex_row().child(ui::button(
                    "login",
                    "扫码登录",
                    ui::ButtonVariant::Accent,
                    p,
                    login,
                )))
                .into_any_element(),
        }
    }

    /// Tab: 设置 — advertised name, inbox directory, behaviour switches.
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
        let toggle_autostart = cx.listener(|this, _, _window, cx| {
            this.settings.autostart_service = !this.settings.autostart_service;
            this.settings.save();
            cx.notify();
        });

        div()
            .flex_1()
            .flex()
            .flex_col()
            .gap(px(6.))
            .p(px(14.))
            .child(
                div()
                    .text_sm()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child("本机广播名称"),
            )
            .child(ui::text_field(&self.settings.device_name, p))
            .child(div().h(px(4.)))
            .child(
                div()
                    .text_sm()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child("接收目录"),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(10.))
                    .child(div().flex_1().child(ui::text_field(
                        &self.settings.inbox_dir().to_string_lossy(),
                        p,
                    )))
                    // Fit, not Grow: a secondary action should not take half
                    // the row away from the path it acts on.
                    .child(ui::button_with(
                        "inbox-pick",
                        "更改…",
                        ui::ButtonVariant::Standard,
                        ui::ButtonFill::Fit,
                        p,
                        pick_inbox,
                    )),
            )
            .child(div().h(px(6.)))
            .child(ui::check_row(
                "autostart",
                "登录时自动启动接收服务",
                self.settings.autostart_service,
                p,
                toggle_autostart,
            ))
            .child(div().flex_1())
            .child(div().flex().flex_row().child(ui::button(
                "inbox-open",
                "打开接收目录",
                ui::ButtonVariant::Standard,
                p,
                open_inbox,
            )))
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

        let selected = match self.tab {
            Tab::Share => 0u8,
            Tab::Clipboard => 1,
            Tab::Account => 2,
            Tab::Settings => 3,
        };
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
            .flex()
            .flex_col()
            .min_h(px(0.))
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

        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(argb(p.bg))
            .text_color(argb(p.text))
            .child(self.render_titlebar(p, cx))
            .child(div().h(px(1.)).w_full().bg(argb(p.divider)))
            .child(
                div()
                    .px(px(14.))
                    .pt(px(12.))
                    .child(self.render_header(p, cx)),
            )
            // The Pivot sits directly under the header: its 48px height already
            // carries the breathing room an extra top margin would double.
            .child(div().px(px(14.)).child(ui::segmented(
                selected,
                match self.tab_previous {
                    Tab::Share => 0u8,
                    Tab::Clipboard => 1,
                    Tab::Account => 2,
                    Tab::Settings => 3,
                },
                p,
                move |index, window, cx| on_select(&index, window, cx),
            )))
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
