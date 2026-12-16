# macOS 与 Windows 共用 Rust 核心

**两端共用的代码必须用 Rust 实现。** 判断方法是把 macOS 换成 Windows，若输入相同、结果也应相同，这条规则就放在 Rust。即使目前只有 macOS 调用，也遵循这个边界。

下一轮效率与共用模块整理的范围、优先级和验收方式见[代码效率与跨平台共用重构方案](refactoring-plan.md)；该文是待实施计划，当前职责和进度仍以本文为准。

## 功能归属

「迁移前」记录本轮重构的起点。表中列出目标分工，实际进度见下方清单。

| 功能 | 迁移前 | Rust 负责 | 平台负责 |
|---|---|---|---|
| 小米账号、扫码登录和证书 | Rust + Swift | 登录状态、轮询、超时、证书注册和注销 | 展示二维码、系统凭据存储 |
| 小米互联协议与认证 | Rust | 报文、加密、握手和权限状态 | 系统密钥与用户授权 |
| 双向文件传输 | Rust + Swift | 收发、文件夹递归展开与系统元数据过滤（`mc-daemon::native_send::expand_send_paths`）、校验、进度、任务状态和取消 | 文件/文件夹选择、拖放、目录授权、资源管理器/访达定位与通知 |
| mDNS 发现 | Rust | 广播、浏览、地址和端口解析 | 网络权限 |
| BLE 发现 | Swift | FC66 字段解析、合法性检查、候选优先级（`mc-ble`） | CoreBluetooth 或 Windows WinRT `BluetoothLEAdvertisementWatcher` |
| 设备合并 | Swift + Rust | DID 去重、地址更新、过期、排序、探测计划与并发探测（`mc-core::peers`、`mc-daemon::native_send::probe_peers_batch`） | 展示列表、设备固定（Pin）和手动地址输入 |
| 历史设备 | Swift + Rust | 缓存格式、上限、合并和文件读写 | 提供存储路径、迁移旧偏好 |
| 剪贴板连接 | Swift + Rust | 自动连接条件、退避、与投屏互斥和恢复时序（`mc-core::clipboard`，macOS 经 `mc_clipboard_policy_request`、Windows 进程内直接调用） | 读取系统剪贴板、接收手动断开/连接操作 |
| 剪贴板内容 | Swift + Rust | MIME 编解码、敏感标记策略、去重和防回环 | 读取系统标记、监听及写入剪贴板 |
| 投屏协议 | Rust | 控制通道、RTSP、RTP、MPEG-TS 解封装 | 网络权限 |
| 投屏会话 | Swift + Rust | 生命周期、重试、认证顺序、多设备隔离 | 辅助进程、窗口创建、置顶和焦点 |
| 独立应用、接力 | Swift + Rust | 最近应用（`PhoneApp`）、选定后认证、横竖屏与画布尺寸协商、虚拟屏 DPI 与缩放档位策略（`mc-core::mirror`） | 选择界面、密度菜单与快捷键、报告窗口逻辑尺寸 |
| 视频解码与显示 | Swift | 编码协商、帧顺序、关键帧恢复策略 | macOS VideoToolbox；Windows Media Foundation（H.264/HEVC MFT，启动投屏/相机自动检测 HEVC 扩展缺失并一键跳转 Microsoft Store） |
| 音频播放 | Swift + Rust | 格式协商、时间戳、缓冲与丢包策略、默认音量规则 | macOS Core Audio；Windows Media Foundation AAC-LC + `waveOut` |
| 原生手机相机 | Rust | 同账号镜头发现、关联、授权状态、取流、横竖屏裁剪/旋转规则和释放 | 显示镜头与预览、窗口尺寸切换、镜像/置顶与系统授权交互 |
| 虚拟摄像头 | Rust + Swift（OBS 桥接） | 本地回环 MPEG-TS 广播（供 OBS 媒体源）与流生命周期 | macOS CoreMediaIO 推流至 OBS Virtual Camera（免 Apple 付费签名）；Windows 提供本地 HTTP MPEG-TS 流供 OBS 媒体源拉流 |
| 指纹 / 生物识别解锁 | Swift + Rust | 挑战处理、绑定、认证状态与超时（`mc-identity::trust`） | macOS Touch ID 或 Windows Hello（`UserConsentVerifier`）+ 本地 RSA-2048 私钥签名 |
| 设置和配置 | Swift + Rust | 共用配置模型、默认值、校验与迁移 | 平台偏好、登录项和权限设置 |
| 更新检查 | Swift | 版本比较、检查间隔、发布信息解析 | 选择安装方式、系统提示 |
| 界面、系统托盘和通知 | Swift | 可复用的事件、状态和错误类型 | 界面布局、系统菜单、通知和交互 |
| 跨端文件拖拽 | Rust | `ProtoDrag`、`ChannelFrame` 的 `StreamEvent`/`StreamData`、拖拽状态机与 `com.xiaomi.mirror:synergy` 协同发流（`mc-mirror::wire`、`mc-proto::channel`、`mc-daemon`） | AppKit 拖放目标/拖拽源、`NSFilePromiseProvider` 落盘、临时图片物化 |
| 设备身份与手机端机型展示 | Rust + Swift | 设备类型常量与广播/Hello/SyncFrame 的 `device_type`、本机名称字段 | 系统设备名称、窗口展示；同账号卡片文案与图标由手机端按 `device_type` 映射 |

## 依赖与接口

- `mc-proto` 等协议 crate 处理协议细节。`mc-core` 汇总跨平台业务规则，不依赖 Swift、Windows SDK 或 `mc-ffi`。
- `mc-daemon` 负责网络和服务运行时，CLI 及 `mc-ffi` 共用同一套 Rust 规则。平台通过 C ABI 或 Rust API 输入事件并消费结果。
- `mc-ffi` 负责参数转换、句柄和内存所有权。修改 C ABI 时同步两份 `mc_ffi.h` 和调用端，保留既有 JSON 字段与错误语义。
- 平台输入应转换为普通数据。例如系统蓝牙 API 提交 FC66 字节，Rust 返回候选地址。蓝牙广播只提供线索，不能替代同账号认证。

### 设备身份与手机端机型展示（2026-12-14）

手机「小米互传」同账号卡片上的「我的 MacBook」不是广播名称：HyperOS 的 `MiShareDeviceView` 用 `global_my` 模板加 `getDeviceModelName()` 本地生成；本机当前 `device_type=14` 被判定为 `isMacBook()`，图标为 `ic_device_mac`。这部分文案与图标不属于可由客户端自由填写的协议字段；「设置 → 本机广播名称」只改广播名/本机展示名称，不会改变该卡片。

2026-12-17 最终决定全平台统一 `mc_proto::platform::lyra_device_type() == 14`（TYPE_COMPUTER），Windows 的 mDNS、Hello、证书与普通 SyncFrame/ReplySyncFrame 均不再使用 OtherPc 21；硬件/model/OS 仍保留 Windows 标识。**通知同步是例外**：开启通知同步时，接收 Mesh、投屏预注册、ReplySyncFrame 与相机同步帧的 `TrustedDeviceInfo.device_type` 统一使用 `TYPE_PAD (2)` 并附带 `NotificationTrans`，这是 HyperOS 将锁屏通知经局域网推送的必要条件；关闭通知后统一回14，实时回复不得再插 `DEVICE_OFFLINE`。壳启动默认保留稳定 DID，只有显式设置 `MCL_AUTO_MIGRATE_IDENTITY` 才自动重签。投屏主链路复用同账号注册时也必须能完整接收 `pcmanager:miLyraShareTransfer` 文件，直接写入接收目录后通过 `ServiceEventReporter` 进入普通 `ServiceEvent::FileReceived` 通知路径，不在投屏窗口叠顶部横幅；电脑向手机拖入投放时，HyperOS 会拒绝 `TYPE_PAD(2)` 的 `com.xiaomi.mirror:synergy` 逻辑连接，实现会在已认证的投屏主链路上临时切到普通电脑类型14、完成建链或失败后恢复通知身份并补回归测试。Windows 的 21 试验能在手机显示「我的笔记本」，但本客户端在真机上出现直传 `peer rejected logical connection with status 2`、相机不弹授权、通知订阅成功却不推送，多次重登与重新签发21后仍复现。没有手机固件证据，不能断言“系统不支持21”；这是本客户端21适配未完成，现为恢复功能回退14，代价是手机按类型14显示「我的 MacBook」。完整问题记录、已尝试方案和证据边界见 [小米互传设备卡片：名称、图标与设备类型](mishare-device-identity.md)。

## 迁移与验收

1. **已迁移第一批设备发现规则。** `mc_ble::parse_fc66` 解析广播，`mc_core::peers` 统一历史设备去重、数量上限、在线列表合并、过期、排序和探测候选选择。Swift 经 `mc_ble_parse_fc66` 和 `mc_peer_request` 调用，仍负责扫描、汇总 mDNS/BLE 输入并触发一轮刷新，以及读写 `UserDefaults` 旧偏好；2026-12-16 已将并发探测执行、超时、逐个失败回报与一次合并缓存写回迁入 Rust（`mc_peer_request` 的 `operation = probe`），不再由 Swift 的 `TaskGroup` 调度每个探测；`peers.json` 的读取、规范化、原子写入与损坏报错也由 Rust 负责（`load_file` / `save_file`）。剩余平台侧编排是扫描并行和 `UserDefaults` 迁移。
2. 隔离 Unix 控制套接字、目录和剪贴板实现，补充 Windows 编译检查。先验证纯 Rust crate，再验证服务与 C ABI。
3. 迁移登录、剪贴板、文件任务和服务管理，覆盖手动断开、重连及取消。2026-12-16 已把剪贴板自动连接条件、失败退避、投屏互斥后的恢复时序迁入 `mc-core::clipboard`，Swift 只上报状态与时钟，不再保存退避秒数；剪贴板系统读写和手动断开状态仍待迁移。
4. 迁移投屏、独立窗口、接力与音视频策略，分别验证状态机和真机音画。其中独立应用窗口的平板默认比例（3:2）、四档 16 像素对齐虚拟分辨率阶梯（省电标准 2× 2400px / 均衡平板 3× 3040px / 高清平板 3.6× 3840px（默认）/ 超紧凑 4× 4096px）已下沉至 `mc-core::mirror` 并通过 `mc_mirror_app_viewport_json`、`mc_mirror_open_window_with_config`、`mc_mirror_resize_window_with_density` 暴露，同方向调整统一走 `ProtoScreenAction::Resize`（`type=12`），Swift 侧仅负责偏好持久化与界面交互，不再保留重复视口计算。跨端文件拖拽的协议、状态机与协同发流也已在 Rust（`mc-mirror::wire`、`mc-proto::channel`、`mc-daemon`），平台侧只保留拖放交互、`NSFilePromiseProvider` 与窗口提示。
5. 完善相机取流与平台输出。单独记录镜头发现、关联、收到视频帧和会议软件选用结果。
6. 接入 Windows 客户端，验收蓝牙、网络、剪贴板、身份认证和媒体设备。编译通过不能替代 Windows 真机测试。2026-12-16 已将并发探测 `probe_peers_batch` 与文件夹递归展开 `expand_send_paths` 提升到 `mc-daemon::native_send` 供两端共用，并在 `apps/desktop-gpui` 接入 WinRT BLE 扫描、`mc-core::peers` / `mc-core::clipboard` / `mc-core::mirror` / `mc-core::camera`、投屏 HEVC（Media Foundation MFT，缺失时自动检测并一键跳转 Microsoft Store 安装 OEM HEVC 扩展）与 `waveOut` 音频、独立应用窗口/接力、跨端拖拽、Windows Hello 解锁、手机相机与本地 HTTP MPEG-TS 流。2026-12-17 已统一 Windows 到 `device_type=14`（通知同步时副链路使用 `TYPE_PAD(2)+NotificationTrans`），Hello 继续跟随本地证书类型；投屏/相机不再在接收 Mesh 活跃时反复置离线，投屏主链路完整接收手机分享。以上协议与壳回归均已通过本机自动化，真实 Xiaomi 手机现场验收仍待进行，详见 [小米互传设备卡片：名称、图标与设备类型](mishare-device-identity.md)。

每次迁移同时删除平台端对应算法，保留 Rust 单元测试和平台接口回归测试。跨平台规则变更时同步更新本表。

2026-12-16：删除未被生产代码引用的 `mc-channel` 占位 crate。实际服务通道协商走 `mc-daemon` 的 `ChannelSocket` 实测路径；等该路径稳定后从真实调用提取共用状态机，不再保留与实现脱节的空模型。同账号 `AccountPair` 发起方状态机已从阻塞的 `native_send` 路径和事件驱动的 `receive_probe` 路径合并到 `mc-daemon/src/mesh_initiator.rs`：mesh 与 synergy 共用 `AccountPairFlow`，阻塞的 CLI 路径与事件驱动的服务路径共用 `MeshInitiator`，不再分别维护 OfferAck、ClientNotify、ServerNotify、ClientFinished、ServerFinished 的迁移逻辑。

### 原生相机验收记录

2026-12-13 在 Xiaomi 16 上实测：

- **同账号设备在线同步与硬件关联**：通过 `00150323` Mesh 完成 `SyncFrame` 后，手机将本机标记为在线（`isRemoteDeviceOnline=true`）；`distributedHardware` 查询返回前后两颗镜头（均支持 `1920×1080`、最高 30 fps），`ASSOCIATE` 返回完成回调，`rpcCamera.open` 返回 `code=0`。
- **反向 `cameraP2P` 通道与实时视频流**：手机在 `rpcCamera.configure` 阶段复用已有物理 KCP 连接反向发起 `com.milink.service:cameraP2P` 通道；本机通过 `MirrorPrimaryBridge` 承接并完成同账号认证与二级通道协商后，`configure` 返回 `ip`、WFD RTSP 端口（如 `8236`）与 `outputStreams`。WFD RTSP 按镜头能力对齐 `1920×1080` 协商后，前后两颗镜头均实测收到 1080p ~30fps HEVC 实时视频帧，并在结束时干净完成 `TEARDOWN`、`rpcCamera.close` 与 `RELEASE`（`releaseConfirmed=true`）。
- **macOS 实时预览与 OBS 虚拟摄像头桥接**：点击菜单栏面板中的「手机相机」会直接打开原生实时预览窗口（通过 `--camera auto` / `UINT32_MAX` 自动优先前置镜头、回退首颗镜头，无需先展开只读参数面板）。实测 Xiaomi 16 上 `vtcamera` + WFD 1.0 编码器固定输出 `1920×1080` 正向横屏流（请求 `1080×1920` 会导致编码器缓冲不匹配 0 帧超时，传入 `rotation=0` 或 `origin_width=1080, origin_height=1920` 后手机端仍覆盖回传感器角度并以 `zoom: 1.5` 输出 `1920×1080` 横屏）；因此 Rust 侧（`mc-core::camera` + `mc-daemon`）即时应答 `onCustomCallback("deviceOrientation", degrees)` 消除 30 秒超时，同时默认「自动」模式按实际编码流比例完整展示 16:9 横屏（避免二次裁切），并在底部菜单保留手动「竖屏裁切（9:16）」「横屏（16:9）」「顺时针旋转 90° / 重置旋转」选项且同步作用到 OBS 直推像素流。预览窗口底部提供「OBS 虚拟相机」菜单，在仅临时签名（ad-hoc）条件下提供两种桥接方式：① 直接向已启用的 `OBS Virtual Camera` CoreMediaIO Sink 流推帧（免开 OBS 主界面，需在 macOS「系统设置 → 登录项与扩展 → 相机扩展」启用 OBS Virtual Camera）；② 开启 Rust 侧 `127.0.0.1` 回环 HTTP MPEG-TS 服务（`http://127.0.0.1:<端口>/camera.ts`）供 OBS 媒体源或跨平台客户端拉流。已在 Xiaomi 16 上实测 `--camera auto` 独立拉起、即时承接反向 `distributedHardware` 与 `cameraP2P` 通道、`deviceOrientation` 回调毫秒级应答零超时、1080p ~30fps HEVC 编码出流与 `SIGTERM` 干净释放闭环；画面比例/旋转状态机、本地回环 MPEG-TS 服务均已通过单元测试。**OBS 虚拟摄像头实际推流与 OBS 媒体源拉流尚待用户现场验收；独立系统级 CMIO 相机扩展受 macOS SIP 与 Apple Developer 签名要求限制，暂不内建。**

硬件查询使用带序号的 REQUEST，关联与释放使用 MESSAGE。Rust 负责设备同步、硬件关联/释放、`cameraP2P` 承接、WFD RTSP 取流与镜头切换状态机；macOS 负责镜头列表、窗口渲染与交互。CLI 可用 `mcl camera-probe --to <地址:端口>` 只读查询，显式添加 `--lens front` 或 `--lens back` 会完整测试关联、收帧并释放。
