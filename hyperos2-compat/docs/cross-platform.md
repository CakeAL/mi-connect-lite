# 跨平台边界与共用 Rust 核心

**两端共用的规则必须用 Rust 实现。** 判断方法：把 macOS 换成 Windows，若输入相同、期望输出也相同，这条规则就放在 Rust。协议编解码、状态机、合并与缓存策略、重试、配置默认值和媒体调度遵循这一边界；窗口、系统剪贴板、解码器、音频输出和权限交互由平台负责。

当前实现进度与待办见 [性能与共用重构现状](refactoring-plan.md)。

## 当前职责划分

| 能力 | 共用 Rust | macOS 适配 | Windows 适配 |
| --- | --- | --- | --- |
| 账号、扫码登录、云端证书 | `mc-identity` 的登录、轮询、超时与证书注册/注销 | Swift 展示二维码、发起登录流程 | GPUI 展示二维码、进程内驱动登录 |
| 协议与认证 | `mc-proto`、`mc-identity`、`mc-transport` | 系统权限与密钥存储 | Win32/WinRT 系统能力 |
| 文件互传 | `mc-daemon`、`mc-express`（1.5s 滑动窗口平滑速率、大文件 KCP 保活响应）收发、校验、进度；`native_send::expand_send_paths` 递归展开与元数据过滤 | 文件选择、拖放、访达定位、通知 | 文件选择、拖放、资源管理器定位、Toast |
| mDNS 发现 | `mc-discovery`、`mc-proto::discovery` 广播/浏览/解析 | 本地网络权限 | 网络权限、Windows 防火墙 |
| BLE 辅助发现 | `mc-ble` 解析 `FC66` 线索与候选规则 | CoreBluetooth 扫描 | WinRT `BluetoothLEAdvertisementWatcher` 扫描 |
| 设备合并与缓存 | `mc-core::peers`、`mc-daemon::native_send::probe_peers_batch`；`peers.json` 读写 | 上报扫描结果、设备 Pin 与列表交互 | 同左，直接调用 Rust API |
| 剪贴板连接策略 | `mc-core::clipboard`：自动连接、退避、手动控制与媒体互斥 | 经 FFI 上报状态、执行手动操作 | 直接调用，进程内上报状态 |
| 剪贴板编解码与防回环 | `mc-clipboard::{codec,sync}`、`mc-core::clipboard`、`mc-proto::message_center`（含敏感类型名单与 Windows 序列号短路） | `NSPasteboard` 读写；敏感类型判断委托 `mc-core::clipboard` | `mc-clipboard` Win32 后端（`GetClipboardSequenceNumber` 短路）与注册格式判断 |
| 投屏协议与会话 | `mc-mirror`、`mc-daemon::native_mirror`：控制通道、RTSP/RTP、TS 解封装、输入映射、生命周期与视口策略 | `MiConnectMirror` 辅助进程、VideoToolbox 解码与显示 | GPUI 窗口、Media Foundation 解码、D3D11 VideoProcessor 覆盖窗口直出，失败时回退 CPU |
| 独立应用、接力、跨端拖拽 | `mc-core::mirror`、`mc-mirror::wire`、`mc-proto::channel`、`mc-daemon` 的握手、子屏/协同发流与拖拽状态 | `RecentAppsView`、`MirrorWindowController`、拖放与 `NSFilePromiseProvider` | `mirror/picker.rs`、GPUI 窗口、`synergy` 传流、资源管理器落盘与定位 |
| 音频 | `mc-daemon` 取流，`mc-mirror::audio` 处理格式、缓冲和限幅。`PlaybackVolume` 保存静音前的非零音量 | Core Audio 播放 | Media Foundation 解码与 `waveOut` 播放。投屏窗口使用 `PlaybackVolume`，主窗口通过 `MirrorLayout` 保存上次音量 |
| 手机相机 | `mc-core::camera`、`mc-daemon::native_camera`：关联、取流、裁切/旋转状态与本地 TS 服务 | AVFoundation 预览、OBS Virtual Camera 直推 | GPUI 预览、Media Foundation 解码、本地 HTTP MPEG-TS 流 |
| 生物识别解锁 | `mc-identity::trust` 处理挑战、绑定和签名，`mc-daemon::native_mirror` 发出与平台无关的解锁状态 | LocalAuthentication / 触控 ID | GPUI 浮层引导绑定，CNG RSA-2048 密钥与 Windows Hello（`UserConsentVerifier`）完成验证 |
| 更新检查 | `mc-core::update` 统一版本比较、Release JSON 解析、安全链接校验与状态映射 | `UpdateChecker.swift` 负责网络请求并委托 `mc-ffi` | `src/update.rs` 负责网络请求并直接调用 `mc-core::update` |
| 界面、托盘与通知 | `mc-core::file_notification`（批量接收防抖合并、实时传输进度与 `NotificationStyle`）；`mc-core::notification_center`（通知分类、音效策略、停留时长、历史状态机与入站传输审批 FFI） | SwiftUI / AppKit、`CustomNotificationCenter`、系统通知（默认 Bubble 音效、访达多选定位） | GPUI / Win32 托盘、透明置顶 `CustomNotifyView`、WinRT Toast（`SHOpenFolderAndSelectItems` 多选定位） |
| 发现隐私控制 | `mc-discovery::Responder`（`Visibility::SameAccountOnly` / `Everyone`）与 `mc-daemon::receive_probe`：默认关闭全网组播、仅单播回复同账号白名单并拦截非同账号入站 `Hello` | 「设置 → 设备与隐私 → 允许所有人发现」开关（默认关闭） | 同左，共用 `mc-daemon` / `mc-discovery` 规则 |
| 设备身份与手机端展示 | `mc-proto::platform` 维护 6 种纯局域网可选计算机 `lyraDeviceType`、默认档位（Windows 默认 `21` Windows 笔记本，macOS 默认 `14` MacBook）与型号映射；`mc-identity::cloud_cert` 支持按类型签发 `Cert3` | 设置页设备标识符选择器、本机名称与窗口展示 | 设置页设备标识符按钮组、本机名称与托盘展示 |

## 当前边界说明

- **跨平台界限**：`mc-core` 汇总跨平台业务规则，不依赖 Swift、Windows SDK 或 `mc-ffi`。平台通过 C ABI（macOS）或直接 Rust API（Windows）输入事件并消费结果。`mc-ffi` 只负责参数转换、句柄和内存所有权；修改 C ABI 时必须同步两份 `mc_ffi.h`、调用端与回归测试。
- **文件与账号**：并发探测执行、文件夹递归展开、`peers.json` 规范化与原子写入已在 Rust；账号证书签发与同账号 `AccountPair` 发起方状态机也已统一。macOS 壳仍负责胶水式流程编排。
- **剪贴板**：连接策略、退避与敏感类型过滤已统一下沉到 `mc-core::clipboard`，Windows 侧已接入 `GetClipboardSequenceNumber` O(1) 序列号短路。当前共享编解码支持内联短文本；超长文本与图片的按需拉取尚未完善。
- **媒体**：共享 Rust 负责 TS 解封装、协议与视口/裁切/输入映射。macOS 保留 VideoToolbox/Core Audio 与 Swift 参数集解析；Windows 主投屏已经使用 GPU 零拷贝直出并限制解码队列上界，手机相机预览仍经 `RenderImage` CPU 回读。Windows 解码器内的 HEVC 参数集颜色解析与 macOS `MirrorVideoParser` 的 AVCC 组装尚未统一到共享 crate。
- **更新检查**：版本比较、Release JSON 解析、链接安全校验与 HTTP 错误映射已统一下沉到 `mc-core::update`，两端仅保留各自网络请求与界面状态展示。

## 设备身份

手机「小米互传」同账号卡片上的「我的 小米笔记本 / MacBook」不是广播名称：HyperOS 的 `MiShareDeviceView` 用 `global_my` 模板加 `getDeviceModelName()` 本地生成，广播名称只影响局域网广播名/投屏虚拟屏标题。

当前 `mc_proto::platform` 开放 6 种纯局域网可用的计算机 `lyraDeviceType` 供用户在 Windows 与 macOS 设置页自由选择：本项目 Windows 桌面端默认选择 Windows 笔记本（类型 21）。**Windows / Linux 库默认 `21`（`TYPE_OTHER_PC`，Windows 笔记本 / `ic_windows_pc`，目标机的手机端发现仍待验证）**，**macOS 默认 `14`（`TYPE_COMPUTER`，MacBook）**，同时可选 `13`（iMac）、`15`（Mac Studio）、`16`（Mac Mini）、`17`（Mac Pro）；`4`（小米笔记本 / `TYPE_PC`）因纯局域网下手机发电脑会触发 HyperOS `36018` P2P 冲突已暂从可选项移除（详见 [Wi-Fi Direct P2P 研究](wifi-direct-p2p.md)）。已登录账号时切换设备标识符会自动重签对应类型的 `Cert3` 并重启服务，确保 mDNS、`Hello`、`TrustedDeviceInfo` 与跨设备相机 `distributedHardware` 保持一致。开启通知同步时，类型 14 和 21 的电脑在 Mesh 注册和回复中保留各自的笔记本身份并声明 `NotificationTrans`。其他类型保留原有的平板通知模式；妙享桌面期间接收端 Mesh 暂停，关闭最后一个媒体窗口后再重建。完整映射与验证边界见 [小米互传设备卡片：名称、图标与设备类型](mishare-device-identity.md)。

## 验证方式

- Rust 规则以单元测试、真实本地 Socket 双端集成测试和协议参考向量验证；Windows 本机全量门禁见 [Windows 壳 README](../apps/desktop-gpui/README.md)。
- macOS 的 Swift 测试、FFI 链接与真实 `.app` 构建需在 Mac 上执行；Apple Silicon 与 Intel 的 CI 构建见 [上游说明](../README.upstream.md)。
- 验证层级始终区分：自动测试/本地 Socket 通过、协议向量与 FFI 边界通过、真实 Xiaomi 手机现场操作。macOS 功能矩阵中的现场验证记录仅代表该平台对应功能，不能外推到其他平台。
