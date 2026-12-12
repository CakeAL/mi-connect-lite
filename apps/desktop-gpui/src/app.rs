//! Root panel view: service switches, live log and the in-app QR login.
//!
//! UI pieces come from `crate::ui`; this module holds the state, the
//! in-process service handle and the login flow wiring.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gpui::{
    Animation, AnimationExt, Context, InteractiveElement, IntoElement, ParentElement, Render,
    StatefulInteractiveElement, Styled, Timer, Window, div, ease_out_quint, px, rgb,
};

use crate::login::{self, LoginEvent, QrMatrix};
use crate::service::{Service, ServiceEvent};
use crate::settings::Settings;
use crate::ui;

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
    /// Whether the full-page account management screen is showing.
    show_account: bool,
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
            show_account: false,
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
        for event in self.service.drain() {
            changed = true;
            match event {
                ServiceEvent::Started { port } => {
                    self.status = Status::Running(port);
                    self.log
                        .push(LogEntry::success(format!("服务已启动，UDP 端口 {port}")));
                }
                ServiceEvent::Stopped => {
                    self.status = Status::Stopped;
                    self.log.push(LogEntry::warn("服务已停止"));
                }
                ServiceEvent::FileReceived { name, bytes } => {
                    self.log.push(LogEntry::success(format!(
                        "已接收 {name}（{}）",
                        format_bytes(bytes)
                    )));
                    // Windows notification so a transfer is visible even when
                    // the panel is hidden in the tray.
                    crate::tray::notify("已接收文件", &format!("{name} · {}", format_bytes(bytes)));
                }
                ServiceEvent::PeerConnected { did } => {
                    self.log.push(LogEntry::info(format!("设备已连接：{did}")));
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
                    self.show_account = false;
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
        self.show_account = false;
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

    /// Full-page account management screen (reached via the 管理账户 button).
    ///
    /// Mirrors the QR page's layout so the two read as the same shell: shared
    /// titlebar, a centred card, and a footer button that returns to the panel.
    fn render_account(&self, p: &ui::Palette, cx: &mut Context<Self>) -> gpui::AnyElement {
        let back = cx.listener(|this, _, _window, cx| {
            this.show_account = false;
            cx.notify();
        });
        let sign_out = cx.listener(|this, _, _window, cx| {
            this.sign_out();
            cx.notify();
        });

        let name = self
            .account_name
            .clone()
            .unwrap_or_else(|| "未知账号".to_owned());
        let initial = name
            .chars()
            .find(|c| c.is_alphanumeric())
            .map_or_else(|| "?".to_owned(), |c| c.to_string());
        let inbox = self.settings.inbox_dir().to_string_lossy().to_string();

        div()
            .size_full()
            .bg(rgb(p.bg))
            .text_color(rgb(p.text))
            .flex()
            .flex_col()
            .child(self.render_titlebar(p, cx))
            .child(div().h(px(1.)).w_full().bg(rgb(p.border)))
            .child(
                div()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(14.))
                    .pt(px(26.))
                    .px(px(18.))
                    .child(
                        div()
                            .w(px(64.))
                            .h(px(64.))
                            .rounded_full()
                            .bg(rgb(p.accent))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_color(rgb(p.accent_text))
                            .text_size(px(26.))
                            .child(initial),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .items_center()
                            .gap(px(4.))
                            .child(div().text_size(px(15.)).child(name.clone()))
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(p.muted))
                                    .child("小米账号 · 已登录"),
                            ),
                    )
                    .child(div().h(px(2.)))
                    .child(self.account_info_row("接收目录", &inbox, p))
                    .child(self.account_info_row("登录状态", "凭据与证书已在本地保存", p)),
            )
            .child(
                div()
                    .px(px(14.))
                    .pb(px(14.))
                    .flex()
                    .flex_row()
                    .gap(px(8.))
                    .child(ui::button(
                        "sign-out",
                        "退出登录",
                        &ui::primary_button_style(p),
                        sign_out,
                    ))
                    .child(ui::button(
                        "account-back",
                        "返回",
                        &ui::secondary_button_style(p),
                        back,
                    )),
            )
            .into_any_element()
    }

    /// One label/value row on the account page.
    fn account_info_row(&self, label: &str, value: &str, p: &ui::Palette) -> gpui::AnyElement {
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(3.))
            .px(px(10.))
            .py(px(8.))
            .rounded(px(6.))
            .bg(rgb(p.surface))
            .border_1()
            .border_color(rgb(p.border))
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(p.muted))
                    .child(label.to_owned()),
            )
            .child(div().text_xs().child(value.to_owned()))
            .into_any_element()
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
                            .bg(rgb(if matrix.row(y)[x] { 0x000000 } else { 0xffffff }))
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
            .bg(rgb(p.bg))
            .text_color(rgb(p.text))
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
                            .bg(rgb(p.qr_card))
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
                            .text_color(rgb(p.muted))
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
                        &ui::secondary_button_style(p),
                        cancel,
                    )),
            )
            .into_any_element()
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

    /// Renders the log card.
    fn render_log_card(&self, p: &ui::Palette) -> gpui::AnyElement {
        let rows: Vec<_> = self
            .log
            .iter()
            .rev()
            .take(9)
            .rev()
            .map(|entry| ui::log_row(entry.level, &entry.message, p))
            .collect();
        div()
            .flex_1()
            .min_h(px(0.))
            .rounded(px(8.))
            .bg(rgb(p.surface))
            .border_1()
            .border_color(rgb(p.border))
            .p(px(10.))
            .overflow_hidden()
            .flex()
            .flex_col()
            .gap(px(5.))
            .children(rows)
            .into_any_element()
    }

    /// Main panel layout.
    fn render_panel(&self, p: &ui::Palette, cx: &mut Context<Self>) -> gpui::AnyElement {
        let login_click = cx.listener(|this, _, _window, cx| {
            this.begin_login();
            cx.notify();
        });
        let manage_click = cx.listener(|this, _, _window, cx| {
            this.show_account = true;
            cx.notify();
        });
        let inbox_click_card = cx.listener(|this, _, _window, cx| {
            this.open_inbox();
            cx.notify();
        });
        let inbox_pick = cx.listener(|_this, _, _window, _cx| {
            // The native dialog is modal; raise it on a background thread
            // and hand the result to the poll loop, so the gpui render loop
            // never freezes behind a dialog.
            std::thread::spawn(|| {
                // pick_folder returns None both when the user cancels and when
                // the dialog cannot be raised; either way hand a result back so
                // the UI never looks dead.
                let picked = crate::tray::pick_folder("选择文件接收目录")
                    .map(|dir| dir.to_string_lossy().into_owned());
                if let Ok(mut slot) = PICK_RESULT.lock() {
                    *slot = Some(picked);
                }
                PICK_DONE.store(true, Ordering::SeqCst);
            });
        });
        let inbox_click_footer = cx.listener(|this, _, _window, cx| {
            this.open_inbox();
            cx.notify();
        });

        let signed_in = self.account_name.is_some();

        div()
            .size_full()
            .flex_1()
            .flex()
            .flex_col()
            .p(px(14.))
            .gap(px(12.))
            .child(
                div()
                    .rounded(px(8.))
                    .bg(rgb(p.surface))
                    .border_1()
                    .border_color(rgb(p.border))
                    .p(px(10.))
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .child(self.switch_row(
                        "svc-row",
                        "互传接收服务",
                        "手机通过小米互传发送文件到本机",
                        self.service.is_running(),
                        p,
                        cx,
                    ))
                    .child(div().h(px(1.)).w_full().bg(rgb(p.border)))
                    .child(self.switch_row(
                        "clip-row",
                        "跨设备剪贴板",
                        "与同账号设备双向同步剪贴板",
                        self.settings.clipboard,
                        p,
                        cx,
                    ))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(4.))
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(10.))
                                    .flex_shrink_0()
                                    .child(
                                        div().text_xs().text_color(rgb(p.muted)).child("接收目录"),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .flex_row()
                                            .gap(px(12.))
                                            .child(
                                                div()
                                                    .id("inbox-pick")
                                                    .text_xs()
                                                    .text_color(rgb(p.link))
                                                    .cursor_pointer()
                                                    .on_click(inbox_pick)
                                                    .child("更改目录"),
                                            )
                                            .child(
                                                div()
                                                    .id("inbox")
                                                    .text_xs()
                                                    .text_color(rgb(p.link))
                                                    .cursor_pointer()
                                                    .on_click(inbox_click_card)
                                                    .child("打开"),
                                            ),
                                    ),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(p.muted))
                                    .child(self.settings.inbox_dir().to_string_lossy().to_string()),
                            ),
                    ),
            )
            .child(self.render_log_card(p))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap(px(8.))
                    .child(if signed_in {
                        ui::button(
                            "manage-account",
                            "管理账户",
                            &ui::secondary_button_style(p),
                            manage_click,
                        )
                    } else {
                        ui::button(
                            "login",
                            "扫码登录小米账号",
                            &ui::primary_button_style(p),
                            login_click,
                        )
                    })
                    .child(ui::button(
                        "inbox-btn",
                        "打开接收目录",
                        &ui::secondary_button_style(p),
                        inbox_click_footer,
                    )),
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

        if self.show_account {
            return self.render_account(p, cx);
        }

        if let LoginView::Waiting { matrix, tips } = &self.login {
            let matrix = matrix.clone();
            let tips = tips.clone();
            return self.render_login(p, &matrix, &tips, cx);
        }

        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(p.bg))
            .child(self.render_titlebar(p, cx))
            .child(div().h(px(1.)).w_full().bg(rgb(p.border)))
            .child(self.render_panel(p, cx))
            .into_any_element()
    }
}
