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
| BLE 扫描（mc-ble） | `BlePeerScanner`（CoreBluetooth） | WinRT `BluetoothLEAdvertisementWatcher` 被动解析 `FC66` | 小 |
| 投屏与相机壳（macos/MiConnectLite + mc-ffi） | Swift AppKit/AVFoundation | GPUI 窗口 + Media Foundation（H.264/HEVC MFT，缺失 HEVC 扩展自动检测并一键跳转商店）+ `waveOut` 音频 + 键鼠/导航/置顶/独立应用/接力/跨端拖拽/Windows Hello/手机相机与本地 MPEG-TS 流 | 持续中 |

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
- **投屏期间手机 → Windows 文件互传**：投屏/独立应用建立的同账号主链路会预注册相同 DID，HyperOS 可能把分享发到这条链路而不是接收服务端口。现在投屏主链路也会完整接受 `pcmanager:miLyraShareTransfer` 文件邀请，Express TCP 数据面直接写入普通接收目录，再通过 `ServiceEventReporter` 回到原来的 `ServiceEvent::FileReceived` 队列——由主面板接收记录/横幅和 Windows Toast 通知呈现，投屏窗口不再额外绘制「已接收文件」顶部横幅。本地真实 UDP/TCP 的 `mirror_primary_accepts_phone_share_when_hyperos_reuses_its_mesh_registration` 回归测试覆盖了这条路径。
- **通知与投屏身份像 macOS 一样分时使用**：开启通知同步时，接收 Mesh 的通知帧使用 `TYPE_PAD(2)+NotificationTrans`，否则 HyperOS 订阅成功但不推送；关闭时统一为 14。打开投屏/手机相机前先断开同账号 Mesh（与 macOS 的 `disconnectClipboard()` 一致），并计入异步建窗期间的 `app_windows_opening`，避免轮询抢在窗口登记前自动重连。投屏预注册会先发 `ChangeNotifyFrame(DEVICE_OFFLINE)` 清掉手机可能残留的 `TYPE_PAD` 条目（例如接收进程刚重启、旧 Mesh 没能优雅退出的情况），再写入普通电脑类型 14，因此协同通道不会再被拒（status 3），也不会中途切回身份把投屏和上传一起断掉。关闭最后一个媒体窗口后自动重连主 Mesh、重新订阅通知，通知身份随之恢复。实时 `ReplySyncFrame` 前也不再反复插入 `DEVICE_OFFLINE`。
- **手机相机授权提示**：相机启动前的 `sync_camera_peer` 不再发送 Windows 专用的 `DEVICE_OFFLINE` 清理帧。该帧只应用于普通剪贴板/通知 Mesh 的首次类型缓存清理；在相机刚启动时把同一 DID 先置离线再上线，会让部分手机错过 `distributedHardware` 关联授权弹窗。相机现在只在稳定的同账号在线会话上发起关联请求，并沿用通知同步开启时的 `TYPE_PAD + NotificationTrans` 身份。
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
  **2026-12-17 最终决定：`lyraDeviceType` 统一为14（TYPE_COMPUTER）**：mDNS、Hello、证书与普通 SyncFrame/ReplySyncFrame 使用14，不再使用 OtherPc 21；hardware/model/OS仍为Windows。**通知同步例外**：只有接收通知的 Mesh 在通知同步开启时使用 TYPE_PAD (2)+NotificationTrans，否则 HyperOS 接受订阅但不推送；关闭通知后统一回14。投屏/相机按 macOS 方式在打开前暂停同账号 Mesh、关闭后自动恢复通知订阅，所以媒体主链路和拖入投放始终走电脑类型14。壳启动默认保留已签发的稳定 DID；自动重签仅在显式设置 `MCL_AUTO_MIGRATE_IDENTITY` 时执行，避免启动时 DID 反复变化导致 HyperOS 订阅/分享目标失效。需要迁回14时请重新登录或运行 `mcl cert-enroll --force`。手机按类型14显示「我的 MacBook」；这是暂停21兼容性试验、优先恢复直接互传、相机与通知功能的取舍。21试验中本客户端出现直传 `peer rejected logical connection with status 2`、相机不弹授权、通知订阅成功但不推送，多次重登和统一21证书仍复现；无手机固件证据，不能断言手机不支持21。完整故障记录见 [小米互传设备卡片：名称、图标与设备类型](mishare-device-identity.md)。以下21说明为历史试验记录。
  **证书与 Hello 必须同类型**：2026-12-16 真机实测 Hello field 5 报 21、而 Cert3 CN
  结尾是旧的 14 时，Xiaomi 16 会在 `AccountPairHandshake ClientFinished` 返回
  `alert status 202`。长期方案已接入：Windows 的 `enroll_device_certs` 以
  `lyra_device_type()` 申请证书（`deviceType` 与 CN 后缀均为 21，`fetch_cert3` 会校验
  签发结果与请求一致）；Hello 改为跟随本地 `IdentityCertBundle.device_type`，新 21 证书
  发 Hello=21，旧 14 证书发 Hello=14 继续兼容。Windows 壳启动时若发现本地仍是旧类型证书且存有账号会话，会后台自动重新签发类型 21 的新证书（新密钥/DID），并通过 `IdentityMigrated` 触发服务重启；这样旧版留在 `C:\mcl-target\release\.config\mcl\identity.json` 的 14 类型证书不会再把 Hello 报成 MacBook。登录页重新登录或 `mcl cert-enroll --force` 同样可完成迁移。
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
- **投屏（妙享桌面）与手机相机**：
  - 设备卡片提供「投屏」「独立应用」「接力」「手机相机」「设为首选」入口；「独立应用」只打开一个与 macOS `RecentAppsView` 等价的紧凑选择窗口（最近应用列表 + 刷新 + 手输 Android 包名），不会弹出或切到主屏投屏页面；选定后才用隐藏的私有主会话打开独立应用窗口。主投屏与独立应用窗口共用 `MirrorView`，手机相机使用独立 `CameraView`。
  - **视频解码**：H.264 走 Windows 系统自带 `CMSH264DecoderMFT`；HEVC 通过 `MFTEnumEx` 枚举已安装的 Media Foundation HEVC 解码器（如「来自设备制造商的 HEVC 视频扩展」或显卡 MFT），启动投屏/独立应用/应用接力/手机相机时自动检测是否已安装，未安装时在主面板 InfoBar 与投屏/相机窗口提示并提供一键跳转 `ms-windows-store://pdp/?ProductId=9n4wgh0z6vhq` 安装；均在解码线程完成旋转/裁切/镜像/缩放到 `canvas` + `paint_image`（每帧 `drop_image` 回收）。
  - **音频播放**：`MirrorController::start_with_audio` 接入 `mirror/audio.rs`（Media Foundation AAC-LC → PCM / S16LE PCM → Win32 `waveOut`），仅控本机音量。AAC 输入媒体类型从系统解码器的 ADTS 模板派生并替换采样率/声道，修复 `SetInputType` 返回 `MF_E_INVALIDMEDIATYPE` 导致所有 AAC 帧被丢弃的真正无声原因；解码器初始化加入回归测试。默认本机音量 100%；旧版保存的默认静音在设置迁移时一次改为可听，显式选择的 0% 保留。设置页可输入 0–100 的任意整数百分比，已打开的投屏与独立应用窗口立即生效。
  - **键鼠/导航/置顶/手势**：支持左键触控、右键返回、滚轮、`Ctrl+滚轮` 双指捏合缩放、键盘与 IME 文本输入、`Ctrl+V` 粘贴、`Alt+方向键` 导航以及窗口置顶（`HWND_TOPMOST`）。投屏窗口不渲染顶部工具栏，参照 macOS 客户端在底部 54px 托盘的圆角 dock 中等宽放置返回/主页/多任务、音量/静音、密度与置顶。旧的每格行数倍率 `wheel_clicks_from_lines`、`ScrollRemainder` 和滚轮动作队列已删除；设置页提供单位为手机像素/行的「妙享桌面滚轮速度」，旧配置里的 `mirror_wheel_lines` 被 serde 忽略以兼容升级。宿主原始 delta 直接交给共享 Rust 输入层：鼠标滚轮不能直接发送原生注入滚轮（小红书等 WebView 正文会完全忽略），因此采用“即时到位、只延迟抬手”：`wheel_swipe_path_with_density` 以原始行数乘用户设置值（默认 **96 手机像素/行**，范围 **1–1024**，设置页「妙享桌面滚轮速度」实时调整并持久化；标准三行一格约 **288px**）生成拖控路径，**全部 Down/Move 在该滚轮事件内同步发送**，页面当场到达最终偏移；ticker 不参与移动，所以输入结束后绝不会继续缓慢滚动。只延后 Up：终点保持 128ms（ticker 每 32ms 发一个同坐标静止 Move）让 Android VelocityTracker 清零，再正常 Up；这使系统不把它识别成点击/双击，也不会触发 tail fling。原生 Precision Touchpad 不经过该路径，继续使用系统连续像素事件和自有惯性。Windows Precision Touchpad 改用独立连续路径：GPUI DirectManipulation 的 `ScrollDelta::Pixels` + `TouchPhase` 先累计约 6 逻辑像素再判定为有意滚动并按下（对齐 macOS `MirrorTrackpadScrollStart` 的阈值）；`trackpad_scroll_anchor` 对水平手势采用同款定向锚点——向右移动时从手机宽度 22% 处起手、向左移动时从 78% 处起手，保留约 78% 的横向行程，解决此前从屏幕中心起手导致横滑一半就撞边停住的问题；垂直手势保持光标锚点。随后 `touchpad_scroll_pixels` 按视频宽度/逻辑画布宽度换算成手机像素，按原生事件频率立即转发 `Down → Move… → Up`，不经过滚轮行换算或 ticker 动画，支持触控板惯性。双指缩放使用 GPUI `on_pinch` 的 `PinchEvent::delta` 与 Started/Moved/Ended：`PinchTransform` 移植 macOS `MirrorTrackpadTransform` 的宽初始跨度锚点几何，`trackpad_pinch_scale` 对累计缩放做 macOS 风格增益，两指张开放大、收拢缩小并限制在屏幕内；Ctrl+滚轮保留离散缩放回退。按住的手势在用户主动点击左键时先抬手取消，避免两条触控流冲突。解码目标使用物理像素画布：GPU 只缩小不放大，只有下采样后仍覆盖物理目标才减半，避免高 DPI 下列过小造成文字发虚。GPU DXVA/D3D11 回读的 NV12 纹理包含宏块对齐的右侧/底部填充：先按 MFT 当前输出类型的尺寸裁切，随后在帧回调按控制通道真实显示尺寸和源/输出比例再次去除 gutter（原地 BGRA 裁剪），保证底部不再出现被拉伸的填充条。独立应用窗口采用与 macOS 相同的 **3:2** 画布 **1080×720**，GPUI Windows bounds 是客户区，加54px dock 后为 **1080×774**。现场日志表明窗口与帧本身尺寸正确（画布1080×721、确认视口3040×2032@240、源帧3072×2048）；小红书在自身输出中把 UI 限制在约20:9的区域，上下黑带是 App 的 letterbox，不是窗口比例。20:9外部窗口方案已撤销，保持macOS的3:2；高清3.6×请求3840×2560@180。首次打开对齐 macOS：竖屏 Streaming 时先发一次横屏视口但不标记完成，手机真正报横屏 Streaming 后再强制应用保存视口，避免 HyperOS 旋转期间忽略首次 Resize。`MediaPipeline.fit` 持久保存解码目标，解码器创建前收到的首次 Resize 不再丢失。独立应用现在有意以逻辑画布1080×720作为解码上限，3072×2048源选择factor2得到1536×1024并轻微放大到窗口，以降低全分辨率像素转换开销、改善平板模式滚动；主投屏保持物理像素全分辨率。解码线程跳过已有更新帧时的旧画面转换。横屏确认后还会按500ms间隔发送4次“差异视口→标准视口”稳定重试，避免相同Resize被HyperOS去重。日志记录两阶段视口、重试和首帧尺寸。解码帧携带的原生方向立即驱动竖屏/横屏窗口尺寸调整并居中，转回竖屏恢复原尺寸，不再等待可能迟到的 `SIZE_CHANGED` 控制通知；首次竖屏同样贴合手机构图，不留左右黑边。镜像窗口注册 `ElementInputHandler`，可打印字符与中文 IME 以 Android keycode 0 文本提交（对齐 macOS `insertText`），并去重 `WM_CHAR` 回显。
  - **独立应用窗口与应用接力**：复用 `mc-core::mirror` 四档 16px 对齐虚拟分辨率（省电 2× / 均衡 3× / 高清 3.6× / 超紧凑 4×，`Ctrl+- / Ctrl+= / Ctrl+0` 切换）、拖边防抖 `ResizeApplication`、最近应用查询（`query_recent`）与手动包名输入。
  - **跨端文件拖拽**：向投屏/独立应用窗口拖入文件或文件夹触发 `ProtoDrag` + `synergy` 传流；手机拖出文件自动落盘至接收目录并支持在资源管理器定位。
  - **跨端 Windows Hello 解锁**：`src/trust.rs` 使用 Windows CNG 生成并持久化独立 RSA-2048 密钥（`%APPDATA%\mcl\trust_rsa.key`，导出 270B PKCS#1 公钥）并由 WinRT `UserConsentVerifier` 保护签名。
  - **手机相机与本地流**：`src/camera/` 驱动 `mc_daemon::native_camera::run_stream`，支持前置/后置镜头切换、水平镜像、自动/9:16 竖屏裁切/16:9 横屏、顺时针旋转 90°/重置、窗口置顶，以及开启本地 `127.0.0.1` HTTP MPEG-TS 流并一键复制地址供 OBS 媒体源拉流。
- **发现、互传、剪贴板、通知与日志补齐**：
  - **多源发现与缓存回退**：`Service::discover` 并行运行 mDNS 与 WinRT BLE `FC66` 被动扫描，结合 `peers.json` 历史缓存由 `mc_core::peers::plan_probes` + `mc_daemon::native_send::probe_peers_batch` 并发单播探测并经 `PeerSnapshot` 合并；支持设备「设为首选」（Pin）与手动输入 `IP:端口` 直连探测。
  - **文件夹递归发送与精准定位**：共享 `mc_daemon::native_send::expand_send_paths` 递归展开文件夹并跳过隐藏文件/系统元数据（支持面板拖拽、快传小窗拖拽和「选择文件夹…」按钮）；收到文件记录完整路径，传输历史点击图标执行 `explorer.exe /select,<path>` 定位具体文件。
  - **媒体期间的同账号 Mesh（对齐 macOS）**：接入共享 `mc-core::clipboard`（指数退避重试、手动「连接/断开」及 `IP:端口` 直连、关窗后的恢复判断）。打开投屏/手机相机前调用 `pause_mesh_for_media` 断开同账号 Mesh，等媒体窗口全部关闭后按 `ResumeAfterMirror` 自动重连并重新订阅通知。这样投屏/相机只使用电脑类型14，通知 Mesh 单独使用 `TYPE_PAD(2)+NotificationTrans`，不会争抢同一个 DID 的设备类型；投屏期间通知同步会暂停，与 macOS 客户端一致，关闭窗口后恢复。
  - **通知权限检测与点击直达**：通过 WinRT `ToastNotifier.Setting` 检测系统通知横幅开关并在设置页提示跳转 `ms-settings:notifications`；为手机通知 Toast 注册 `Activated` 回调，点击横幅直接打开对应应用的独立窗口。
  - **可编辑文本框、周期更新与日志落盘**：实现支持键盘编辑、粘贴与 IME 的 `TextInput` 组件（用于本机广播名称、手动地址直连、独立应用包名、音量输入）。它向 GPUI 注册 `ElementInputHandler`，让真实 Windows `WM_CHAR`/IME 文本进入输入框，并一次性消费与 `WM_KEYDOWN` 重复的 `WM_CHAR` 回显；启动时每 7 天自动检查 GitHub Release；运行日志同步落盘至 `%LOCALAPPDATA%\MiConnectLite\miconnectlite.log`（超 2 MiB 自动轮转），日志浮层与设置页均提供一键在资源管理器定位日志文件。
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

## 七、相对 macOS v0.2.0 的功能对照与剩余平台差异（2026-12-16 更新）

> 对照基线：[macOS 客户端功能清单](macos-features.md)。下表逐项核对 Windows GPUI 壳当前实现状态；**所有「已实现（待真机验收）」条目均已通过 Windows 编译、clippy 与单元/无头测试，但与真实 Xiaomi 手机的现场互操作验收尚未完成**（见第八节验收层级声明）。

| macOS 功能（见功能清单） | Windows 现状 |
| --- | --- |
| BLE 被动辅助发现 | 已实现（待真机验收）：WinRT `BluetoothLEAdvertisementWatcher` 被动扫描 `FC66` 并经 `mc_ble::parse_fc66` 解析 |
| 历史设备缓存与单播回退探测 | 已实现（待真机验收）：接入 `peers.json` 缓存、`mc_core::peers::{PeerSnapshot, plan_probes}` 与共享并发探测 `probe_peers_batch` |
| 设备固定选择（Pin）与手动地址直连 | 已实现（待真机验收）：设备卡片支持「设为首选」持久化排序，互传页与剪贴板页均提供 `IP:端口` 手动直连输入框 |
| 文件夹递归发送 | 已实现（待真机验收）：共享 `expand_send_paths` 递归展开并过滤系统元数据，支持面板拖拽、快传小窗拖拽与「选择文件夹…」 |
| 全局拖拽托盘快传小窗 | 部分差异（已支持文件与文件夹拖拽、设置页开关与托盘右键手动呼出）：通过 `WH_MOUSE_LL` 监测资源管理器与桌面拖拽；浏览器或第三方文件管理器拖起仍不自动弹出 |
| 在资源管理器中定位具体接收文件 | 已实现：记录接收文件完整路径，点击后以 `explorer.exe /select,<path>` 定位并选中具体文件 |
| 剪贴板自动连接/退避重试、手动连接与断开、媒体期间暂停并恢复 Mesh | 已实现（待真机验收）：完整接入共享 `mc-core::clipboard` 退避状态机、手动连接/断开、手动地址直连；打开媒体前暂停同账号 Mesh，关闭后自动恢复并重订通知，投屏主链路也能完整接收手机分享 |
| 点击通知直达手机独立应用窗口 | 已实现（待真机验收）：WinRT Toast 绑定 `Activated` 回调，点击已同步的手机通知直接拉起对应应用独立窗口 |
| 通知权限与横幅状态检测 | 已实现：通过 `ToastNotifier.Setting` 检测通知禁用状态，在设置页提示并一键打开 `ms-settings:notifications` |
| 妙享桌面 HEVC 解码 | 已实现（待真机验收）：通过 Media Foundation `MFTEnumEx` 枚举已安装的 HEVC MFT 解码；启动投屏/独立应用/应用接力/手机相机时自动检测是否已安装 HEVC 扩展，缺失时提醒并提供一键跳转 `ms-windows-store://pdp/?ProductId=9n4wgh0z6vhq`（来自设备制造商的 HEVC 视频扩展） |
| 独立应用窗口（最近应用、按包名打开、显示密度四档） | 已实现（待真机验收）：拉取 `query_recent`、手输包名、接入 `mc-core::mirror` 四档密度与 `Ctrl+- / Ctrl+= / Ctrl+0` 快捷键 |
| 应用接力 | 已实现（待真机验收）：设备卡片「接力」或投屏应用菜单直接迁移前台应用到独立窗口 |
| 跨端文件拖拽（拖入/拖出） | 已实现（待真机验收）：拖入投屏窗口走 `ProtoDrag` + `synergy` 传流；手机拖出文件落盘接收目录并提供一键定位 |
| 跨端生物识别解锁（macOS 触控 ID / Windows Hello） | 已实现（待真机验收）：Windows CNG 生成 RSA-2048 密钥（270B PKCS#1）+ WinRT `UserConsentVerifier`（Windows Hello）签名解锁，设置页支持开关与重置绑定 |
| 投屏键盘输入（含粘贴） | 已实现（待真机验收）：接入 `mc_mirror::input::android_key`、IME 文本提交与 `Ctrl+V` 剪贴板粘贴 |
| 触控板多指手势与三指接管 | 部分平台差异：支持 Precision Touchpad `Ctrl+滚轮` 双指捏合缩放与 `Alt+方向键` 返回/主页/多任务快捷键；Windows 无法无驱动全局拦截系统三指手势 |
| 投屏底部导航键（主页/返回/多任务） | 已实现（待真机验收）：投屏窗口底栏提供返回 / 主页 / 多任务按钮 |
| 投屏音频播放与本机音量 | 已实现（待真机验收）：Media Foundation AAC-LC / S16LE PCM → Win32 `waveOut` 播放，默认 100% 本机音量（旧默认静音迁移为可听），可自定义 0–100%，仅调本机音量 |
| 投屏窗口置顶（Pin） | 已实现：参照 macOS 的底部 dock 提供置顶按钮切换 `HWND_TOPMOST`，顶部工具栏已移除 |
| 手机相机：实时预览、镜头切换/镜像/置顶、比例裁切与旋转 | 已实现（待真机验收）：独立 `CameraView` 窗口驱动 `native_camera::run_stream`，完整接入 `mc_core::camera` 裁切/旋转与镜像/镜头切换/置顶 |
| OBS 虚拟相机直推 / 本地回环 HTTP MPEG-TS | 部分平台差异：已接入本地 `127.0.0.1` HTTP MPEG-TS 流开关与一键复制地址（供 OBS 媒体源拉流）；macOS CoreMediaIO 直推无 Windows 对等免签名系统接口 |
| 在界面内编辑本机广播名称 | 已实现：设置页接入可编辑 `TextInput`（支持粘贴与 IME）及「保存」按钮，保存后自动重启服务生效 |
| GitHub Release 更新检查 | 已实现：支持设置页手动检查与启动时 7 天周期自动检查，发现新版可一键打开 Release 页 |
| 运行日志落盘与快捷打开 | 已实现：日志同步写入 `%LOCALAPPDATA%\MiConnectLite\miconnectlite.log`（2 MiB 自动轮转），日志浮层与设置页均可一键定位文件 |

## 八、验收层级声明（诚实边界）

- ✅ 已做：Windows 本机单元测试、真实本地 socket 双端集成测试、release 构建与 CLI 冒烟、
  GPUI 壳的托盘/面板/主题/DPI/扫码渲染在本机截图验证；2026-12-16 轮补齐第七节各项
  Windows 壳缺失功能（BLE `FC66` 解析、历史设备缓存与并发探测、设备 Pin 与手动直连、
  文件夹递归发送、资源管理器 `/select` 精准定位、剪贴板退避重试/手动控制/投屏互斥、
  Toast 权限检测与点击激活、`TextInput` 广播名编辑、2 MiB 轮转落盘日志、投屏 HEVC
  MFT（含启动自动检测与商店一键跳转）、AAC/PCM `waveOut` 音频、键盘/IME/粘贴/导航/置顶/捏合手势、
  独立应用窗口/四档密度/接力、跨端拖拽、Windows Hello CNG RSA-2048 解锁、手机相机
  预览窗口与本地 HTTP MPEG-TS 流）。
  上述改动全部通过 `gate.ps1`（`cargo fmt --check`、`clippy -D warnings`、主工作区
  全量测试、壳 61 项单元与无头界面测试，另 1 项联网扫码测试默认 ignore）。
- ⚠️ 部分：扫码登录的**网络链路**已用真实 Passport 会话验证（会话创建、二维码载荷、
  长轮询端点），但**手机端确认到证书签发**的完整闭环尚未完成现场验收。
- ❌ 未做：与真实 Xiaomi 手机在同一局域网的 BLE 辅助发现/互传/剪贴板/锁屏通知点击/
  投屏（含 HEVC/音频/独立应用/拖拽/Windows Hello）/手机相机现场验收；
  本轮界面改动尚未经用户截图确认。
  （需真机操作验证后，本报告的互操作结论才可升级为「真机通过」。）
