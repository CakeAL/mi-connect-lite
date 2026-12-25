# 跨平台边界与共用 Rust 核心

**两端共用的规则必须用 Rust 实现。** 判断方法：把 macOS 换成 Windows，若输入相同、期望输出也相同，这条规则就放在 Rust。协议编解码、状态机、合并与缓存策略、重试、配置默认值和媒体调度遵循这一边界；窗口、系统剪贴板、解码器、音频输出和权限交互由平台负责。

当前实现进度与待办见 [性能与共用重构现状](refactoring-plan.md)。

## 当前职责划分

| 能力 | 共用 Rust | macOS 适配 | Windows 适配 |
| --- | --- | --- | --- |
| 账号、扫码登录、云端证书 | `mc-identity` 的登录、轮询、超时与证书注册/注销 | Swift 展示二维码、发起登录流程 | GPUI 展示二维码、进程内驱动登录 |
| 协议与认证 | `mc-proto`、`mc-identity`、`mc-transport` | 系统权限与密钥存储 | Win32/WinRT 系统能力 |
| 文件互传 | `mc-daemon`、`mc-express` 收发、校验、进度；`native_send::expand_send_paths` 递归展开与元数据过滤 | 文件选择、拖放、访达定位、通知 | 文件选择、拖放、资源管理器定位、Toast |
| mDNS 发现 | `mc-discovery`、`mc-proto::discovery` 广播/浏览/解析 | 本地网络权限 | 网络权限、Windows 防火墙 |
| BLE 辅助发现 | `mc-ble` 解析 `FC66` 线索与候选规则 | CoreBluetooth 扫描 | WinRT `BluetoothLEAdvertisementWatcher` 扫描 |
| 设备合并与缓存 | `mc-core::peers`、`mc-daemon::native_send::probe_peers_batch`；`peers.json` 读写 | 上报扫描结果、设备 Pin 与列表交互 | 同左，直接调用 Rust API |
| 剪贴板连接策略 | `mc-core::clipboard`：自动连接、退避、手动控制与媒体互斥 | 经 FFI 上报状态、执行手动操作 | 直接调用，进程内上报状态 |
| 剪贴板编解码与防回环 | `mc-clipboard::{codec,sync}`、`mc-proto::message_center` | `NSPasteboard` 读写；Swift `AppModel` 仍维护一份敏感格式过滤 | `mc-clipboard` Win32 后端与注册格式判断；预取文本摘要后写入共享状态 |
| 投屏协议与会话 | `mc-mirror`、`mc-daemon::native_mirror`：控制通道、RTSP/RTP、TS 解封装、输入映射、生命周期与视口策略 | `MiConnectMirror` 辅助进程、VideoToolbox 解码与显示 | GPUI 窗口、Media Foundation 解码、D3D11 VideoProcessor 覆盖窗口直出，失败时回退 CPU |
| 独立应用、接力、跨端拖拽 | `mc-core::mirror`、`mc-mirror::wire`、`mc-proto::channel`、`mc-daemon` 的握手、子屏/协同发流与拖拽状态 | `RecentAppsView`、`MirrorWindowController`、拖放与 `NSFilePromiseProvider` | `mirror/picker.rs`、GPUI 窗口、`synergy` 传流、资源管理器落盘与定位 |
| 音频 | `mc-daemon` 取流，`mc-mirror::audio` 处理格式、缓冲和限幅。`PlaybackVolume` 保存静音前的非零音量 | Core Audio 播放 | Media Foundation 解码与 `waveOut` 播放。投屏窗口使用 `PlaybackVolume`，主窗口通过 `MirrorLayout` 保存上次音量 |
| 手机相机 | `mc-core::camera`、`mc-daemon::native_camera`：关联、取流、裁切/旋转状态与本地 TS 服务 | AVFoundation 预览、OBS Virtual Camera 直推 | GPUI 预览、Media Foundation 解码、本地 HTTP MPEG-TS 流 |
| 生物识别解锁 | `mc-identity::trust` 处理挑战、绑定和签名，`mc-daemon::native_mirror` 发出与平台无关的解锁状态 | LocalAuthentication / 触控 ID | GPUI 浮层引导绑定，CNG RSA-2048 密钥与 Windows Hello（`UserConsentVerifier`）完成验证 |
| 更新检查 | **尚未共用**：`mc-core` 无 update 模块 | `UpdateChecker.swift` | `src/update.rs` |
| 界面、托盘与通知 | 事件、状态和错误类型在共享 Rust crate | SwiftUI / AppKit、通知中心 | GPUI / Win32 托盘、WinRT Toast |
| 设备身份与手机端展示 | `mc-proto::platform`、`mc-daemon::platform` 的平台字段与 `lyra_device_type()` | 本机名称与窗口展示 | 本机名称、托盘名称；手机端按类型映射文案与图标 |

## 当前边界说明

- **跨平台界限**：`mc-core` 汇总跨平台业务规则，不依赖 Swift、Windows SDK 或 `mc-ffi`。平台通过 C ABI（macOS）或直接 Rust API（Windows）输入事件并消费结果。`mc-ffi` 只负责参数转换、句柄和内存所有权；修改 C ABI 时必须同步两份 `mc_ffi.h`、调用端与回归测试。
- **文件与账号**：并发探测执行、文件夹递归展开、`peers.json` 规范化与原子写入已在 Rust；账号证书签发与同账号 `AccountPair` 发起方状态机也已统一。macOS 壳仍负责胶水式流程编排。
- **剪贴板**：连接策略与退避已下沉到 `mc-core::clipboard`；内容敏感过滤仍有两份实现（Rust 后端与 Swift `AppModel`），待按 [重构现状](refactoring-plan.md) 合并。当前共享编解码支持内联短文本；超长文本与图片的按需拉取尚未完善。
- **媒体**：共享 Rust 负责 TS 解封装、协议与视口/裁切/输入映射。macOS 保留 VideoToolbox/Core Audio 与 Swift 参数集解析；Windows 主投屏已经使用 GPU 零拷贝直出，手机相机预览仍经 `RenderImage` CPU 回读。Windows 解码器内的 HEVC 参数集颜色解析与 macOS `MirrorVideoParser` 的 AVCC 组装尚未统一到共享 crate。
- **更新检查**：macOS 与 Windows 各自实现响应映射、版本比较与提醒状态，行为尚存在差异；计划下沉为 `mc-core::update`，尚未实施。

## 设备身份

手机「小米互传」同账号卡片上的「我的 MacBook」不是广播名称：HyperOS 的 `MiShareDeviceView` 用 `global_my` 模板加 `getDeviceModelName()` 本地生成；`device_type=14` 被判定为 `isMacBook()`，图标为 `ic_device_mac`。广播名称只影响广播名/投屏虚拟屏标题，不改变该卡片。

当前 macOS 与 Windows 统一使用 `mc_proto::platform::lyra_device_type() == 14`（`TYPE_COMPUTER`）；Windows 的 hardware / model / OS 字段仍保留 Windows 标识。唯一例外是通知同步：开启时接收通知的 Mesh 帧使用 `TYPE_PAD (2)` + `NotificationTrans`，关闭后恢复 14。妙享桌面期间接收端 Mesh 会暂停，投屏主链路作为唯一 `00150323` 注册；cast 通道通过 `MSG_CLIPBOARD` / `ProtoClipboard` 双向传输剪贴板，不再额外建立第二条剪贴板 Mesh。最后一个媒体窗口关闭并等投屏主链路退出后，才重建接收端 Mesh。相机仍按分时暂停。壳启动默认保留稳定 DID，仅在显式设置 `MCL_AUTO_MIGRATE_IDENTITY` 时自动重签。21（OtherPc）试验因本客户端适配问题已回退，完整记录与证据边界见 [小米互传设备卡片：名称、图标与设备类型](mishare-device-identity.md)。

## 验证方式

- Rust 规则以单元测试、真实本地 Socket 双端集成测试和协议参考向量验证；Windows 本机全量门禁见 [Windows 壳 README](../apps/desktop-gpui/README.md)。
- macOS 的 Swift 测试、FFI 链接与真实 `.app` 构建需在 Mac 上执行；Apple Silicon 与 Intel 的 CI 构建见 [README](../README.md)。
- 验证层级始终区分：自动测试/本地 Socket 通过、协议向量与 FFI 边界通过、真实 Xiaomi 手机现场操作。macOS 功能矩阵中的现场验证记录仅代表该平台对应功能，不能外推到其他平台。
