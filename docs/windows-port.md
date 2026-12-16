# Windows 迁移可行性报告（feat/windows-port 分支）

> 状态：协议栈本体与 GPUI 桌面壳均已在 Windows 本机完成编译、单元测试、本地 socket
> 集成测试与壳交互验证；与真实 Xiaomi 手机的现场互操作验收**尚未完成**（见文末验收层级声明）。

## 一、结论

**可行，且成本远低于预期。** 全部 12 个 crate 的协议层（wire 编解码、mDNS、
KCP 传输、加密、Express 文件面、镜像控制码流）本来就是纯 Rust、零 macOS 依赖，
Windows 上直接可编译。macOS 绑定集中在 4 个边缘模块，均已在本分支完成移植或隔离：

| 模块 | macOS 实现 | Windows 处理 | 迁移成本 |
| --- | --- | --- | --- |
| 控制通道（mc-daemon/control） | Unix socket | TCP + 端点文件 + 令牌认证 | 中 |
| 剪贴板（mc-clipboard） | pbpaste/pbcopy + JXA | clipboard-win 安全封装 + 剪贴板历史敏感格式检测 | 中 |
| 自启服务（service.rs + install） | launchd agent | HKCU Run 键（reg.exe） | 小 |
| mDNS socket | SO_REUSEPORT | cfg 门控；SO_REUSEADDR 已可共享 5353 | 极小 |
| BLE 扫描（mc-ble） | 实为占位常量，扫描在 Swift 壳 | 暂不阻塞；后续可用 WinRT BLE API | 未做 |
| 投屏壳（macos/MiConnectLite + mc-ffi） | Swift AppKit/AVFoundation | 部分移植：GPUI 窗口 + Media Foundation H.264 软解 + 鼠标/滚轮；其余见第七节功能缺口 | 持续中 |

## 二、Windows 验证结果（本分支实测）

- `cargo check --workspace --all-targets`：通过。
- `cargo test --locked --workspace`：25 个测试目标全部通过，含
  - mc-daemon 33 项（含 `full_loopback_native_file_receive_from_simulated_phone`
    真实 127.0.0.1 socket 端到端收文件）；
    - mc-clipboard 11 项（含 Windows 真实剪贴板读写往返）；
  - mc-control 6 项（含 TCP 端点文件 + 令牌往返）。
- `cargo clippy --locked --workspace --all-targets -- -D warnings`：通过。
- `cargo fmt --all --check`：通过。
- `cargo build --release --locked -p mc-daemon`：mcl.exe 5.3 MB。
- 冒烟：`mcl status` 正确报告注册表自启状态与 %LOCALAPPDATA% 日志路径。

## 三、改动概览

2. `mc-daemon` 控制通道跨平台 + SO_REUSEPORT 门控。
3. 基础路径与自启：home 兼容 USERPROFILE，配置/日志落 %APPDATA%/%LOCALAPPDATA%，
   install/uninstall/status 走 Run 键，信号注册容错（Windows 无 SIGTERM 语义）。
4. 剪贴板 Windows 后端 + SystemPasteboard 平台别名。
5. fmt/clippy 门禁收敛。
6. 桌面壳 + 本报告（壳方案经 Tauri 2 → WinUI 3 → GPUI 三轮迭代，最终落地纯 Rust GPUI，见 `apps/desktop-gpui`）。

## 四、运行时注意事项（Windows 特有）

- **防火墙**：入站 UDP 5353（mDNS）与动态端口（KCP/Express/控制通道均在 127.0.0.1
  或局域网口）需放行；首次运行会触发 Windows 防火墙弹窗。
- **剪贴板并发**：Win32 剪贴板是全局独占资源，单线程串行访问（测试已按此约束串行）。
- **剪贴板敏感判定**：检测 ExcludeClipboardContentFromMonitorProcessing 与
  CanIncludeInClipboardHistory / CanUploadToCloudClipboard 三个注册格式的零值 DWORD，
  与 1Password/Bitwarden 的 Windows 行为对齐。
- **自启语义降级**：Run 键只做登录启动，无 launchd KeepAlive 等价物；需要守护时
  用 GPUI 托盘壳常驻或计划任务。
- **CLI 输出编码**：中文路径/输出在旧控制台需 chcp 65001；Windows Terminal 无碍。

## 五、桌面壳最终方案（GPUI 纯 Rust）

> **方案迭代记录**：曾先后评估过 Tauri 2（web 壳，被否决）、WinUI 3（C# 双语言成本）与
> GPUI，最终选择 **GPUI 纯 Rust 路线**——仓库保持单语言，托盘/面板/登录闭环已在
> `apps/desktop-gpui` 落地，早期骨架均已删除。

## 六、桌面壳能力（apps/desktop-gpui）

**形态**：托盘常驻的悬浮面板（PopUp 工具窗口，不进任务栏），420×680 DIP 设计尺寸，
按系统 DPI 缩放；浅/深色主题跟随系统即时切换。

- **托盘**：Win32 NotifyIcon（左键切换面板、右键菜单显示/退出、关窗收起到托盘）；
  启动时窗口隐藏，呼出前先按工作区右下角定位再显示，无跳变闪烁
- **弹出/关闭动效**：Win11 浮出控件同款——200ms 淡入 + 自托盘上升 12px（ease-out），
  关闭 130ms 淡出下沉后再 `SW_HIDE`；淡入淡出依赖 DirectComposition 的预乘 alpha 合成
  （根元素透明时透出桌面）；隐藏期间根元素保持全透明，下次显示不会闪出旧内容；
  系统关闭动画效果时退化为即时显示/隐藏。托盘点击的显示/隐藏请求由 60ms 轮询接管
  （原 150ms 会让动效晚起）。
- **标题栏**：自绘 Win11 紧凑标题栏（32px，状态点 + 标题 + UDP 端口 + 关闭按钮），拖拽/关闭走
  `window_control_area` 原生命中；关闭按钮 hover 只提亮叉叉（状态驱动，非样式级联）
- **品牌图标**：按 macOS `scripts/generate-app-icon.swift` 的几何，由
  `scripts/generate-windows-icon.py` 生成 `assets/logo.png`（面板头部）与
  `assets/icon.ico`（exe / 托盘）——橙色渐变圆角方块 + 白色双向箭头
- **组件库** `src/ui.rs`（逐组件对齐 WinUI 3 / Fluent 2，规格来源见壳 README）：
  调色板取 `Common_themeresources_any.xaml` 原值；字阶 Caption 12 / Body 14 /
  BodyStrong 14 / Subtitle 20；页面标签页按 `NavigationView` 顶栏（14px 文字 +
  16×3 指示条）；按钮 32px/4px 圆角三变体；卡片 4px 圆角；InfoBar 横幅（48px 高、
  状态圆 + 标题 + 正文 + 38px 关闭键）；Win11 空状态；底部状态栏（36px 条 + 版本号
  + 电源键）；开关行按 WinUI `ToggleSwitch`：40×20 轨道 + 12px 滑块（悬停 14px、按下 17×14，167ms，距活动边 3px）；悬浮淡入 110ms
- **主题安全**：所有 token 以 `0xAARRGGBB` 存储、经 `argb()` 转换；`#RRGGBB`
  字面量必须走 `opaque()`——`argb(0xffffff)` 曾把 logo 图形、停止按钮文字和登录
  二维码全部变成 alpha 0（透明）。单测 `rgb_literals_never_go_through_argb` 与
  `text_stays_readable_on_every_background` 锁死两类回归
- **动效**：页面切换淡入、指示条 220ms 滑动、开关滑块滑动、悬浮淡入淡出、
  拖拽悬停虚线变实线、发现/发送中的 `arrow_clockwise` 旋转指示
- **进程内接收服务**：`receive_probe` 后台线程驱动，UDP 广播 + 自动收文件 + 剪贴板通道，零子进程
- **同账号 Mesh 自动连接**：开启剪贴板或通知同步时，发现同账号设备后自动发
  `ServiceCommand::ConnectMesh` 建立 `00150323` 通道（剪贴板与通知共用）；每 8 秒重新发现，
  手机息屏后重新亮屏也能自动恢复。手机 → Windows 的文件邀请按 `pcmanager:miLyraShareTransfer`
  服务名识别（旧名 `com.miui.mishare.connectivity:miLyraShareTransfer` 仍支持）。
- **剪贴板同步日志**：剪贴板页在开关卡片下与 macOS 一样显示「剪贴板同步日志」——
  按时间倒序保留本次运行最近 50 条收发记录，每条含方向图标、摘要
  （`来自 <DID>（N 字）` / `同步至手机（<channel> #序号）`）与正文预览
  （最多 3 行）。收到的预览来自共享 `NativeEvent::ClipboardReceived.preview`；
  发出的预览由 `ClipboardSent.preview` 携带，Rust 核心用 `ClipPacket::plain_text()`
  取实际发送的文本并截断到 120 字（短文本解 `BroadcastCodec`，长文本用 `full_text`），
  两个平台看到的是同一份预览。手机短信验证码自动复制也会记入日志。
  日志仅保存在内存中，不落盘
- **进程内扫码登录**：Passport QR 会话真实网络拉取 → 二维码本地栅格化 → 手机确认后
  自动签发 Cert2/Cert3 存入 identity.json → 服务自动以签发 did + 同账号身份重启广播；
  登录页含分步操作引导（设置→小米账号 / 扫一扫 / 扫描 / 确认）
- **稳定性**：登录代际标记（取消/重试后旧轮询不抢占界面）、服务重启有界等待线程退出、
  渲染期设计尺寸守卫（Aero Snap 拉伸后自动复位）、单实例互斥锁（SetLastError 归零后判定）
- **手机锁屏通知同步（v0.2.0 同步自 macOS）**：`mc-core::notification` 同一套 Rust
  协议（`notifi_trans` 订阅/对账/过滤/去重/验证码提取）；Windows 侧只负责呈现——
  以 WinRT Toast 显示，验证码经 `mc-clipboard` 的 `write_text_local_only` 写入剪贴板
  并打 `ExcludeClipboardContentFromMonitorProcessing` 标记（防回环、不进剪贴板历史）。
  设置页开关通过 `ServiceCommand::SetNotificationSync` 运行时生效，不重启服务
- **登录时自动启动**：设置页写 `HKCU\...\Run\MiConnectLite`（与 `mcl install` 共用
  `mc-daemon` 导出的键名/值名常量），读取以注册表为准
- **关于**：版本号 0.2.0 与上游对齐；GitHub 链接
- **构建**：`apps/desktop-gpui/build.ps1`（通过 `vswhere` 初始化 MSVC 环境、产物固定到
  ASCII 路径 `C:\mcl-target`、按 profile 切换 aws-lc-sys 汇编、构建前自动停旧实例）；
  `.github/workflows/release.yml` 只在推送 `v*` tag 或手动 `workflow_dispatch` 时触发；
  其中 `build-windows` job 在 `windows-latest` 上跑 fmt/clippy/无头测试、release 构建、
  截图冒烟并上传 `MiConnectLite-<version>-windows-x86_64.zip` 与 SHA-256，打 tag 时
  与 macOS 产物一起发布
- **门禁**：仓库根 `gate.ps1` 一键跑主工作区 + 壳的 fmt/clippy/test（壳的检查带
  `--features headless-tests`）
- **本机身份**：Windows 构建上报给手机的身份按平台取值——Hello hardware `Windows`、sdk
  `windows`；同账号可信设备信息（手机「同账号设备/互传」列表的数据源）型号 `Windows PC`、
  系统 `Windows`、名称 = 壳里的「本机广播名称」（空则 `COMPUTERNAME` → `MiConnectLite`）；
  **`lyraDeviceType` = 21（OtherPc）**：mDNS `ComputerAdvert` 与
  `SyncFrame` / `ReplySyncFrame` 的 `TrustedDeviceInfo` field 2 由
  `mc_proto::platform::lyra_device_type()` 取值，手机按 `isOtherPc()` 选内置
  `ic_windows_pc` 图标；Windows 还会在首个 `SyncFrame` / `ReplySyncFrame` 前发
  `DEVICE_OFFLINE` 清掉旧版本缓存的类型 14。开启手机锁屏通知同步时 `SyncFrame` 仍上报
  `TYPE_PAD`（2）以保留局域网通知路由。云证书 CN 的设备类型仍为 14。
  **证书与 Hello 必须同类型**：2026-12-16 真机实测 Hello field 5 报 21、而 Cert3 CN
  结尾是旧的 14 时，Xiaomi 16 会在 `AccountPairHandshake ClientFinished` 返回
  `alert status 202`。长期方案已接入：Windows 的 `enroll_device_certs` 以
  `lyra_device_type()` 申请证书（`deviceType` 与 CN 后缀均为 21，`fetch_cert3` 会校验
  签发结果与请求一致）；Hello 改为跟随本地 `IdentityCertBundle.device_type`，新 21 证书
  发 Hello=21，旧 14 证书发 Hello=14 继续兼容。旧证书在退出后重新登录（或
  `mcl cert-enroll --force`）会因类型不匹配重新签发 21，生成新密钥/DID。
  CLI `--name` / FFI 缺省名同样不再用 `MacBook (mcl)`。macOS 的协议取值保持不变。
  见 `mc_proto::platform` 与 `mc_daemon::platform`。
  **验证记录（2026-12-16）**：用现有账号会话在临时 profile 成功签发 `deviceType=21` 的
  Cert3（CN 以 21 结尾）；用该新身份向 Xiaomi 16 `native-send` 完整成功（同账号
  `trust_level=10`，手机接受并写入 34B 测试文件）。旧 14 证书 + Hello=14 的兼容路径也
  已验证到文件 offer。21 类型下的 Windows 图标、投屏与拖拽兼容性仍待 Xiaomi 手机现场
  确认。
- **✕ 关闭**：标题栏关闭按钮走 Win32 非客户区命中（`WindowControlArea::Close` → `WM_CLOSE`），
  gpui 的 `on_window_should_close` 回调里窗口仍在更新栈上，重入 `WindowHandle::update` 会
  报 "window not found"（导致点 ✕ 无反应）；现在回调里用 `App::defer` 延到本次更新结束再
  调 `request_close`，并给按钮加了客户端 `on_click` 兜底；`request_close` 在视图已自认隐藏时
  也会直接 `hide_panel()`，避免窗口「可见却关不掉」
- **开场动画只有一层**：进程第一帧的页面淡入与窗口弹出动效同时起播会让内容看起来「慢半拍
  飞出来」；`tab_epoch == 0` 的首帧页面直接静态绘制，只有窗口本身淡入上滑，切页仍淡入
- **投屏（妙享桌面）阶段 1**：设备卡片「投屏」→ 可缩放窗口；`MirrorController` 与接收器并存；
  Media Foundation 软解 H.264 → NV12 → BGRA → 框滤波缩放（解码线程）→ `canvas`+`paint_image`，
  每帧 `drop_image` 回收；鼠标点击/拖动/滚轮经 `mc_mirror::input` 映射转发。仅接 H.264，
  HEVC、键盘、触控板手势、底部导航、置顶、音频、远程解锁未做；其余缺口见下一节。
  等待真机验收（手机侧确认弹窗、实际帧率）
- **README 截图**：`MiConnectLite --screenshot <dir>` 离屏渲染——面板停在虚拟屏幕外、`SW_SHOWNA`
  不激活、跳过单实例/托盘/接收服务，每页铺演示场景后 `PrintWindow` 抓图并自行退出
- **通知同步跟随上游**：Windows 壳不另写一套逻辑——协议、分批订阅、残留对账退订、名单过滤与验证码
  提取全在共享 crate（`mc_core::notification` / `mc_daemon::receive_probe`），与 macOS 端同一条路径；
  壳只做三件事：开关（`ServiceCommand::SetNotificationSync` 运行时生效，不重启服务）、「打开订阅名单」
  （`%APPDATA%\mcl\notification-apps.json`，文件不存在时先按上游模板生成，可先编辑再开启）、
  「重新加载名单」（`ReloadNotificationConfig`：退订已移除的包并重新订阅）。验证码复制仍由 JSON 的
  `auto_copy_verify_code` 控制：守护进程在剪贴板同步开启时自己写剪贴板，事件里的 `verify_code` 也只在
  开启时携带，壳据此写 Windows 剪贴板并提示。二次启动实例改为向常驻实例的托盘窗口投递消息，由它
  定位并播放开场动画（原先只翻转了本进程的请求标志，常驻实例毫无反应）
- **日志浮层**：日志不再是一条挤占页面的抽屉，而是状态栏上方居中的 Win11 flyout 卡片（宽
  面板 − 24px、8px 圆角、细微描边、环境 + 键两层阴影、160ms 淡入上浮）；页面高度不变，
  点卡片外任意处关闭（点状态栏「日志」仍是开关，不重复触发）
- **滚动条**：自绘 Win11 覆盖式滚动条——右侧 12px 栏、静止
  8px 圆角滑块（距边 2px、最小 30px、圆角 3px，填充 `ControlStrongFillColorDefault`）、
  悬停 400ms 后 167ms 增到 12px 贴边、离开 500ms 缩回、无操作 2s 淡出（Win11 自动隐藏）；
  点轨道翻页、拖滑块 1:1 跟手；只有内容超出视口才存在，不占内容宽度
- **界面框架**：桌面壳使用上游 `gpui 0.3` / `gpui_platform 0.3`（Zed 官方 crates.io 版本）；
  需要最新 stable 工具链（仓库不再设 `rust-version` 下限），Windows 目标的编译与 clippy
  已在本地交叉检查。
- **无头布局测试**：`cargo test --features headless-tests` 用 gpui TestAppContext
  绘制真实 `RootView`（不弹窗），断言 logo/按钮/标签页/指示条/状态栏的 WinUI 固定几何、
  页面区恰好夹在标签页与状态栏之间，并模拟点击/滚动验证命中（切页、日志抽屉、设置开关、
  登录页居中与取消）。9 个场景覆盖两主题四分页；测试进程把 `APPDATA` 指到临时目录，
  不会碰用户真实 settings.json，也不会拉起原生文件对话框或绑定端口
  （轮询与关闭延迟使用执行器计时器，测试时钟可推进；面板之间串行，避免进程级的托盘
  请求原子量被别的测试的轮询吃掉）

## 七、相对 macOS v0.2.0 的功能缺口（2026-12-16 对齐）

> 对照基线：[macOS 客户端功能清单](macos-features.md)。下表只列 Windows GPUI 壳当前**未实现或未暴露**的 macOS 功能；即使共享 Rust 核心已有协议能力，只要壳未接入也计入。已实现项的验收状态仍以 macOS 功能清单和本文末节为准；Windows 端尚未完成真实 Xiaomi 手机现场验收。

| macOS 功能（见功能清单） | Windows 现状 |
| --- | --- |
| BLE 被动辅助发现 | 未实现，只有 mDNS 发现；没有 WinRT BLE 扫描 |
| 历史设备缓存与单播回退探测 | 未接入 Windows 壳：`Service::discover` 只跑一次 mDNS 浏览，没有使用 `peers.json` 缓存或单播回退探测 |
| 设备固定选择（Pin）与手动地址直连 | 未实现：没有固定首选设备，也没有填写 `IP:端口` 的入口 |
| 文件夹递归发送 | 未实现：发送框只接受文件，拖入文件夹会提示「暂不支持文件夹」；文件选择器也只能选文件 |
| 全局拖拽托盘快传小窗 | 部分实现：从资源管理器或桌面拖起文件时，右下角托盘图标上方自动弹出「MiConnectLite 快传」小窗，松开即发送到首台附近设备；主面板已打开时保持主面板不关闭，拖到面板发送区即可；浏览器/第三方文件管理器来源与文件夹拖拽暂不支持 |
| 在资源管理器中定位具体接收文件 | 部分实现：传输记录只有「打开接收目录」，不会选中具体文件 |
| 剪贴板自动连接/退避重试、手动连接与断开、与投屏互斥及结束后恢复 | 部分实现：已自动连接同账号 Mesh 并周期重新发现；尚无 macOS 式退避重试、手动连接/断开及与投屏互斥恢复 |
| 点击通知直达手机独立应用窗口 | 未实现：WinRT Toast 只负责展示，没有点击激活处理 |
| 通知权限与横幅状态检测 | 未实现 macOS 式权限检测；Windows 只尝试 Toast，失败时回退到托盘气泡 |
| 妙享桌面 HEVC 解码 | 未实现：只接入 Media Foundation H.264 软解；HEVC 会提示缺少系统解码器 |
| 独立应用窗口（最近应用、按包名打开、显示密度四档） | 未实现 |
| 应用接力 | 未实现 |
| 跨端文件拖拽（拖入/拖出） | 未实现 |
| 跨端触控 ID 解锁 | 未实现；Windows 没有接通 Windows Hello 等生物识别桥 |
| 投屏键盘输入（含粘贴） | 未实现；当前只转发鼠标按下/移动/松开与滚轮 |
| 触控板多指手势与三指接管 | 未实现 |
| 投屏底部导航键（主页/返回/多任务） | 未实现 |
| 投屏音频播放与本机音量 | 未实现 |
| 投屏窗口置顶（Pin） | 未实现 |
| 手机相机：实时预览、镜头切换/镜像/置顶、比例裁切与旋转 | 未实现；Windows 壳没有相机窗口和入口 |
| OBS 虚拟相机直推 / 本地回环 HTTP MPEG-TS | 未接入 Windows 壳；没有相机窗口或本地流入口 |
| 在界面内编辑本机广播名称 | 未实现：设置页名称只读，需要手动修改 `%APPDATA%\MiConnectLite\settings.json` |
| GitHub Release 更新检查 | 未实现；设置页只有 GitHub 链接 |
| 运行日志落盘与快捷打开 | 未实现：只有内存里的活动日志浮层，没有持久日志文件可供打开或排查 |

## 八、验收层级声明（诚实边界）

- ✅ 已做：Windows 本机单元测试、真实本地 socket 双端集成测试、release 构建与 CLI 冒烟、
  GPUI 壳的托盘/面板/主题/DPI/扫码渲染在本机截图验证；2026-12-14 轮：逐组件对齐
  WinUI 3 规格、修复透明色事故（logo/停止按钮/二维码）、修复 `gpui::img` 相对路径
  被当成 URI 导致 logo 空白、重绘品牌图标、同步上游强推后的 main（通知白名单过滤与
  残留订阅对账退订、README 免责声明）并合入手机锁屏通知到 Windows Toast。
  上述改动通过 `cargo fmt --check`、`clippy -D warnings`、主工作区与壳的全部单元测试
  （壳当前共 43 项无头测试，含颜色/字阶/导航几何/嵌入资源回归）与 release 构建。
  无头布局测试用真实视图绘制与点击命中覆盖两主题四分页；传输记录「在资源管理器中显示」
  按钮的元素 id 也从文件名改为行号，避免同名文件（macOS 截图里就有两条 hqline.mp4）
  共享悬停状态。
- ⚠️ 部分：扫码登录的**网络链路**已用真实 Passport 会话验证（会话创建、二维码载荷、
  长轮询端点），但**手机端确认到证书签发**的完整闭环尚未在 PR 提交前完成真机验收。
- ❌ 未做：与真实 Xiaomi 手机在同一局域网的发现/互传/剪贴板/锁屏通知/投屏现场验收；
  本轮界面改动尚未经用户截图确认。键盘焦点环与可编辑文本框（IME）尚未实现。
  （需真机操作验证后，本报告的互操作结论才可升级为「真机通过」。）
