# Changelog

MiConnectLite 的版本变更记录。格式参考 [Keep a Changelog](https://keepachangelog.com/zh-CN/1.1.0/)，版本号遵循 [Semantic Versioning](https://semver.org/lang/zh-CN/)。

发布时，GitHub Actions 会从本文件中读取与 `v*` 标签对应版本的章节作为 GitHub Release 说明。

## [0.3.1] - 2026-12-30

- 基于上游 0.3.1 合并投屏断流检测、重连及 UDP 回退、DirectComposition 合成、窗口等比缩放、触屏与快传拖拽改进。
- 保留 HyperOS 2 同账号互传与剪贴板兼容模式、独立应用快捷入口、投屏复制和接力窗口尺寸适配。
- Windows x64 更新器只接受同一版本的 `MiConnectLite-hyperOS2_Windows.exe` 与校验清单。安装前复核 SHA-256 和程序架构。
- Windows 回环测试通过先发送 FIN、再读完客户端请求，避免连接重置干扰正常断流测试。

本轮验证中，剪贴板、投屏、独立应用和接力可用。文件双向互传均成功过，手机发往电脑仍有偶发失败。相机预览配置被手机拒绝（-10087）。详见[验证记录](docs/hyperos2-windows.md)。

## HyperOS 2 Compatibility Edition · Windows x64 · 0.3.0

- 为独立 Windows 版增加英文产品名以及[中文](README.md)、[英文](README.en.md)使用说明。保留 0.3.0 基础版本号、程序标识和配置路径。
- 本机已有同账号电脑证书时，可为互传和剪贴板启用 MacBook 兼容模式。投屏继续使用 Windows 身份。
- REDMI Turbo 4 Pro（2.0.216.0.VOLCNXM）上已确认双向互传、剪贴板、投屏、独立应用和应用接力可用。融合设备中心仍未列出电脑。相机和跨设备通知仍待验证。
- 上游整合布局及验证步骤见 [INTEGRATION.md](INTEGRATION.md)。

## [0.3.0] - 2026-12-26

相较 v0.2.1，v0.3.0 重构了跨平台通知中心与设置页，新增隐私模式、设备类型切换、方案 C 拖放快传、传输审批、Windows ARM64 实验性构建，并集中修复了自 v0.2.1 以来反馈的 mDNS 解析、大文件传输、投屏、相机与剪贴板问题。

我们甚至可以通过该协议在两台电脑之间互传：

![两台电脑之间通过 MiConnectLite 快传互传](https://raw.githubusercontent.com/CakeAL/mi-connect-lite/main/pic/pc-to-pc-transfer.jpg)

### Added

- **跨平台自绘通知中心（macOS & Windows）**：支持在「自绘通知 / 系统通知 / 关闭」三种模式间切换；内置 1.5s 滑动窗口平滑的实时传输速率与进度条、多文件合并为单条通知并点击定位选中文件、通知历史栏目与分类筛选、分类弹窗/声音开关、系统提示音预设（macOS 默认 Bubble）、自定义停留时长，以及入站文件传输审批开关（接收前由电脑端同意/拒绝）。
- **隐私模式（仅自己可见）**：设置页新增「允许所有人发现」开关（默认关闭）。关闭时不再向全网组播，仅被动学习同账号手机 IP 并单播回复，拦截陌生设备连接；开启后恢复全网发现。
- **设备类型标识切换**：设置页支持在 6 种纯局域网可用的计算机类型（`21` / `14` / `13` / `15` / `16` / `17`）间切换并自动重签证书；Windows 默认上报 `21`（Windows 笔记本），macOS 默认上报 `14`（MacBook）。暂移除在纯局域网下会触发 HyperOS `MISHARE_P2P_CONFLICT (36018)`（「设备正忙」）的小米笔记本类型（`4`）。
- **方案 C 快传接收框**：1–3 台设备时并排显示目标卡片，拖动文件移入卡片即可自动切换目标并直投；4 台及以上设备时切换为顶部胶囊栏 + 统一拖放区。Windows 端快传小窗固定主屏右下角并置顶，macOS 端修复外层投影灰边。
- **锁屏打开独立应用提示与跨端解锁**：双端在手机锁屏打开独立应用时弹出主屏幕醒目提示窗，Windows 端修复 `IUserConsentVerifierInterop` 呼出 Windows Hello 验证与可关闭解锁卡片。
- **Windows Fluent 界面与投屏交互**：主投屏支持固定导航栏、可折叠右侧工具栏、记忆窗口布局与音量、滚轮/滑块调节音量（约两秒后恢复导航键）、断开后原窗口重连同一设备；托盘面板统一浅深主题 Fluent 控件、字阶与分组布局；独立应用选择器增加空状态提示，相机控件跟随系统明暗主题。
- **Windows ARM64 实验性构建**：`apps/desktop-gpui/build.ps1` 与 Release 工作流新增 `aarch64-pc-windows-msvc` 构建产物（暂未在真机验证）。

### Changed

- **设置页重构与设备展示优化**：macOS 与 Windows 同步重构设置页分组；保留并回填 `device_type`，双端正确标注「电脑」徽章、隐藏电脑端的手机专属按钮（投屏/相机）、默认优先选中手机；旧版 Windows 统一默认广播名迁移为主机名。
- **构建瘦身与跨平台共用核心**：移除重复 `aws-lc-sys` 构建、macOS 共享 `libmc_ffi.dylib`、补齐 Windows Release 优化配置；下沉更新检查与通知中心状态机至 `mc-core`，剪贴板支持序列号短路读取。

### Fixed

- **设备发现与 mDNS 解析**：`Advert::link_port()` 与 `model_name()` 改为 TLV 解析，修复小米 13 等变长 `AppData` 端口错读为 `384` 与中文/带尾字段设备名解析失败；保护已验证端点不被后台 mDNS 覆盖；新增 VPN / TUN / Wintun / Docker 与 `198.18.0.0/15` 虚拟网卡过滤，并修复设备换 IP 后的缓存锁死。
- **文件互传稳定性**：修复文件接收控制应答、重试流与重复落盘（`(1)`/`(2)`），修复大文件发送期间主链路 KCP 保活未响应导致的 `10054` 断连；接收目录支持运行中热更新；修复 Express 停机卡住。
- **手机相机**：兼容不同 HyperOS 查询回复格式与配置超时，优雅断开旧硬件通道，修复二次打开相机卡顿（Xiaomi 16 实测二次连入首帧从 14.99s 降至 1.10s）；修复媒体会话互相占用。
- **投屏与输入法**：Windows 忽略 UDP `10054` 并有限重试 WFD RTSP 重置；投屏鼠标输入改用 `ProtoMouse` 且声明硬件键盘，避免弹出手机软键盘；点击投屏画面时主动激活并聚焦窗口；关闭独立应用副屏时发送 `DestroyScreen (5)` 销毁虚拟屏；统一双端投屏音频缓冲与软限幅；修复窗口僵尸轮询、限制解码队列并减少每帧覆盖层 `SetWindowPos` 抖动。
- **剪贴板**：对齐 `TrustedDeviceInfo` 中 `universalClipboard` 能力位 `[1]` 及 HyperClix 服务能力声明，改用静态话题 ID `2` 兼容旧版 HyperOS，修复投屏期间连接协调与日志落盘。
- **桌面壳与日志**：修复 Windows 快传小窗拖放引用、关闭按钮、退出卡死、透明弹窗与多设备卡片裁切、取消静音音量恢复、面板快速开关残留透明框、长设备名挤压拖放区；增加「点击主面板外自动收起」开关；修复 Windows 日志时间戳误用 UTC `Z`，改为本地时间与显式时区偏移；修复 macOS 句柄竞态崩溃。

### 下载

- macOS 14+（Apple Silicon，arm64）：[MiConnectLite-0.3.0-macos-arm64.zip](https://github.com/CakeAL/mi-connect-lite/releases/download/v0.3.0/MiConnectLite-0.3.0-macos-arm64.zip)
- macOS 14+（Intel，x86_64）：[MiConnectLite-0.3.0-macos-x86_64.zip](https://github.com/CakeAL/mi-connect-lite/releases/download/v0.3.0/MiConnectLite-0.3.0-macos-x86_64.zip)
- Windows 11（x86_64）：[MiConnectLite-0.3.0-windows-x86_64.zip](https://github.com/CakeAL/mi-connect-lite/releases/download/v0.3.0/MiConnectLite-0.3.0-windows-x86_64.zip)
- Windows 11（ARM64，实验构建）：[MiConnectLite-0.3.0-windows-arm64.zip](https://github.com/CakeAL/mi-connect-lite/releases/download/v0.3.0/MiConnectLite-0.3.0-windows-arm64.zip)
- 校验文件：[SHA256SUMS.txt](https://github.com/CakeAL/mi-connect-lite/releases/download/v0.3.0/SHA256SUMS.txt)

macOS 的 Apple Silicon 与 Intel 是两份独立构建，请按芯片选择。功能与平台差异详见 [README](https://github.com/CakeAL/mi-connect-lite/blob/v0.3.0/README.md)。

### 已知限制

- 剪贴板同步目前只支持短文本（≤ 3072 字节），超长文本与图片的按需拉取尚未完善。
- 非投屏状态下的独立剪贴板同步在部分 HyperOS 3 机型（如小米 13）上尚未完成真机复测确认。
- Windows ARM64 构建为实验性产物，尚未在真实 ARM64 设备上完成端到端验收。
- 手机端同账号互传卡片前缀（「我的」）固定来自手机本地资源，协议侧无法自定义该前缀，仅可通过切换 `lyraDeviceType` 改变机型与图标。
- macOS 使用前请退出官方「小米互联服务.app」，避免竞争 mDNS 身份与端口。
- Windows 的 HEVC 投屏与手机相机依赖系统已安装的 Media Foundation HEVC 解码器；缺少时需通过提示安装 OEM HEVC 视频扩展。
- Windows 的 OBS 桥接只提供本地 HTTP MPEG-TS 拉流，不支持 macOS 的 OBS Virtual Camera 直推；Windows 也无法在无驱动的情况下全局接管系统三指手势。

## [0.2.1] - 2026-12-17

### Fixed

- **Windows 登录与自启**：账号凭据、设备证书、匿名设备密钥与 CLI 配置改为固定在 `%APPDATA%\mcl`（macOS / Unix 仍为 `~/.config/mcl`），不再依赖进程的当前工作目录；修复从登录自启运行时出现 `create .\.config\mcl: 拒绝访问 (os error 5)`、无法保存账号的问题。旧版 `.config\mcl` 中的 `account.json`、`identity.json`、`device.key` 会在首次启动时自动迁移，无需重新扫码登录；迁移只执行一次，退出登录后不会重新导入旧凭据。
- **Windows 剪贴板**：修复连接成功后的重连竞态、手动断开后重新开启开关不恢复自动连接、短信验证码双写，以及休眠 / 唤醒后旧 Mesh 未及时重建的问题；剪贴板被其他程序短暂占用时会重试读取，并完善敏感内容识别与防回环。
- **相机与媒体**：修复相机握手阻塞新窗口、关闭窗口后旧握手仍占用连接的问题；macOS 启动相机前先让出同账号通知 Mesh 并刷新过期端口；Windows 在相机 / 投屏切换时正确唤醒 Mesh、避免定时探测干扰媒体主连接。
- **同账号 Mesh 与连接恢复**：修复投屏、相机、文件传输的临时连接退出时误清健康的剪贴板 Mesh，修复逻辑断连误匹配、离线重注册间隔、KCP 重传退避上限与入站临时端口覆盖手机监听端口等问题，提升断线重连与剪贴板恢复稳定性。
- **设备发现**：修复 mDNS 轮询每包阻塞 500ms 以及逐包休眠导致旧端口刷新缓慢的问题，让重启或切换网络后的手机更快恢复连接。
- **macOS 与 mc-ffi**：修复投屏进程退出卡死并增加超时兜底；修复剪贴板连接成功回调重入加锁导致的界面死锁。
- **发布流程**：发布说明合并到根目录的 `CHANGELOG.md`，Release 工作流使用 `taiki-e/create-gh-release-action` 按版本标签读取对应章节创建 Release，再上传校验后的三平台产物。

### 下载

- macOS 14+（Apple Silicon，arm64）：[MiConnectLite-0.2.1-macos-arm64.zip](https://github.com/CakeAL/mi-connect-lite/releases/download/v0.2.1/MiConnectLite-0.2.1-macos-arm64.zip)
- macOS 14+（Intel，x86_64）：[MiConnectLite-0.2.1-macos-x86_64.zip](https://github.com/CakeAL/mi-connect-lite/releases/download/v0.2.1/MiConnectLite-0.2.1-macos-x86_64.zip)
- Windows 11（x86_64）：[MiConnectLite-0.2.1-windows-x86_64.zip](https://github.com/CakeAL/mi-connect-lite/releases/download/v0.2.1/MiConnectLite-0.2.1-windows-x86_64.zip)
- 校验文件：[SHA256SUMS.txt](https://github.com/CakeAL/mi-connect-lite/releases/download/v0.2.1/SHA256SUMS.txt)

macOS 的 Apple Silicon 与 Intel 是两份独立构建，请按芯片选择。功能与平台差异详见 [README](https://github.com/CakeAL/mi-connect-lite/blob/v0.2.1/README.md)。

### 已知限制

- 剪贴板同步目前只支持短文本（≤ 3072 字节），超长文本与图片的按需拉取尚未完善。
- macOS 使用前请退出官方「小米互联服务.app」，避免竞争 mDNS 身份与端口。
- Windows 的 HEVC 投屏与手机相机依赖系统已安装的 Media Foundation HEVC 解码器；缺少时需通过提示安装 OEM HEVC 视频扩展。
- Windows 的 OBS 桥接只提供本地 HTTP MPEG-TS 拉流，不支持 macOS 的 OBS Virtual Camera 直推；Windows 也无法在无驱动的情况下全局接管系统三指手势。

## [0.2.0] - 2026-12-17

> 2026-12-17 重新发布：替换此前发布的 0.2.0 资产，修复 Windows 手机相机连接问题。

相较 v0.1.0，v0.2.0 新增了完整的 **Windows 11 客户端**，并补齐了 macOS 客户端在锁屏通知、手机相机、独立应用窗口、投屏音频与跨端拖拽等方面的能力。

### 新增 Windows 11 客户端（Rust + GPUI）

- 全新的纯 Rust **GPUI** 托盘应用：Win11 Fluent 风格自绘面板、浅 / 深主题、DPI 自适应、托盘常驻和面板动效；不使用 Electron、WebView 或 XAML，分发为单个 `MiConnectLite.exe`。
- 进程内驱动共享协议栈：WinRT BLE `FC66` 辅助发现、历史设备缓存与并发单播回退、设备固定和手动 `IP:端口` 直连；嵌入扫码登录、云端设备证书签发与同账号免确认互认。
- 双向文件互传：手机 → Windows 自动接收，Windows → 手机支持多文件和文件夹递归发送；支持面板拖拽、托盘快传小窗、自定义接收目录、传输记录及资源管理器 `/select` 定位。
- 跨设备剪贴板：实时双向同步、自动重连与指数退避、手动连接/断开、与投屏互斥、敏感内容过滤、防回环及最近 50 条同步日志预览。
- 手机锁屏通知：WinRT Toast 展示、Windows 通知权限检测、点击通知直接打开对应应用窗口、自定义订阅名单、运行中重新加载名单，以及短信验证码自动复制到本机剪贴板。
- 妙享桌面：主屏投屏、独立应用窗口、最近应用列表与手输包名、应用接力、四档显示密度、跨端文件拖拽、Windows Hello 跨端解锁。
- 投屏交互与音画：Media Foundation H.264 / HEVC 解码、AAC-LC / S16LE PCM 音频播放与本机音量调节；支持鼠标 / 右键返回 / 滚轮、键盘与 IME 输入、粘贴、触控板连续滚动和双指捏合，底部 dock 提供导航、音量、显示密度与置顶。
- 投屏性能：主路径使用 D3D11 VideoProcessor 将 NV12 画面直出到穿透覆盖窗口，无需 CPU 回读与 GPUI 上传；媒体结束后释放 GPU 缓存，空闲时回收工作集。缺失 HEVC 解码器时自动检测并提供 Microsoft Store 一键安装入口。
- 手机相机：前后镜头切换、镜像、旋转、16:9 / 9:16 裁切、窗口置顶，以及供 OBS 等软件拉取的本地 HTTP MPEG-TS 流；修复通知同步后手机不响应相机请求、连接与错误状态提示不可见，以及关闭后立即重开失败的问题。
- 系统集成：登录时自动启动、界面内编辑广播名称、界面内手动直连地址、GitHub Release 更新检查、2 MiB 轮转日志与资源管理器定位。

### macOS 客户端新增与增强

- **锁屏通知同步**：同步手机锁屏通知，内置常用应用订阅名单并支持自定义 JSON 名单与热重载；短信验证码自动复制到剪贴板；点击通知直接打开对应应用的独立窗口。
- **手机相机**：原生实时预览、前后镜头切换、镜像、画面裁切与旋转；支持 OBS Virtual Camera 直推和本地回环 HTTP MPEG-TS 流。
- **独立应用窗口**：从手机最近应用列表或手动输入包名打开应用，支持拖边缩放、四档 16px 对齐显示密度与平板模式；新增应用接力。
- **妙享桌面音频**：支持 AAC-LC / S16LE PCM 投屏音频播放与本机音量调节。
- **触控板与手势**：新增双指滑动、捏合缩放 / 旋转、三指上滑多任务 / 下滑回桌面，以及全局三指手势接管。
- **跨端文件拖拽**：文件 / 图片拖入主屏或独立应用窗口投放，也支持从手机拖出文件落到 Mac。
- **互传增强**：文件夹递归发送、设备固定、手动地址直连、历史设备缓存与并发单播回退、默认接收目录 `~/MiConnect`（避免后台写入 `~/Downloads` 的 TCC 提示）。
- **剪贴板增强**：连接失败退避重试、投屏期间自动暂停并在媒体窗口关闭后恢复，以及同步日志中的发送与接收内容摘要。
- **窗口与系统集成**：独立应用 / 投屏 / 手机相机窗口支持 Dock 图标、最小化、关闭与 Dock 菜单重新打开。

### 两端共用核心与其他新增

- 抽取并补充跨平台 Rust 业务核心 `mc-core`（设备合并与缓存、剪贴板连接策略、通知订阅与验证码提取、投屏视口策略、相机裁切状态）。
- 新增共享的通知同步、投屏输入映射与音频、手机相机取流、独立应用子屏、跨端拖拽协议及设备身份统一实现。
- GitHub Actions 新增 Windows x86_64 构建，与 macOS Apple Silicon（arm64）和 macOS Intel（x86_64）一起发布；Release 提供 `SHA256SUMS.txt`。
- 新增 Windows 无头界面测试、Rust 共享规则单元测试和本地真实 Socket 双向集成测试，发布前统一运行 fmt / clippy / test 门禁。

### 下载

- macOS 14+（Apple Silicon，arm64）：[MiConnectLite-0.2.0-macos-arm64.zip](https://github.com/CakeAL/mi-connect-lite/releases/download/v0.2.0/MiConnectLite-0.2.0-macos-arm64.zip)
- macOS 14+（Intel，x86_64）：[MiConnectLite-0.2.0-macos-x86_64.zip](https://github.com/CakeAL/mi-connect-lite/releases/download/v0.2.0/MiConnectLite-0.2.0-macos-x86_64.zip)
- Windows 11（x86_64）：[MiConnectLite-0.2.0-windows-x86_64.zip](https://github.com/CakeAL/mi-connect-lite/releases/download/v0.2.0/MiConnectLite-0.2.0-windows-x86_64.zip)
- 校验文件：[SHA256SUMS.txt](https://github.com/CakeAL/mi-connect-lite/releases/download/v0.2.0/SHA256SUMS.txt)

macOS 的 Apple Silicon 与 Intel 是两份独立构建，请按芯片选择。功能与平台差异详见 [README](https://github.com/CakeAL/mi-connect-lite/blob/v0.2.0/README.md)。

### 已知限制

- 剪贴板同步目前只支持短文本（≤ 3072 字节），超长文本与图片的按需拉取尚未完善。
- macOS 使用前请退出官方「小米互联服务.app」，避免竞争 mDNS 身份与端口。
- Windows 的 HEVC 投屏与手机相机依赖系统已安装的 Media Foundation HEVC 解码器；缺少时需通过提示安装 OEM HEVC 视频扩展。
- Windows 的 OBS 桥接只提供本地 HTTP MPEG-TS 拉流，不支持 macOS 的 OBS Virtual Camera 直推；Windows 也无法在无驱动的情况下全局接管系统三指手势。
