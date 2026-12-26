# AGENTS.md — mi-connect-lite 协作与开发指南

本文件为在本仓库中工作的 AI 编码代理（Agent）和开发者提供统一的项目上下文、架构约束、验证标准与协作规范。

---

## 1. 项目定位与核心目标

`mi-connect-lite` 是用 Rust 独立实现的小米互联（HyperConnect / Lyra）跨平台互联核心，同时提供 macOS（SwiftUI）与 Windows（Rust + GPUI）客户端。核心目标是**不运行 Electron、不依赖官方「小米互联服务.app」，也不要求手机端安装任何第三方伴侣 App**，直接与 HyperOS 系统自带的「小米互传」与跨设备剪贴板互通：

1. **设备互认**：通过 `_lyra-mdns._udp` 实现手机与 Mac 互相发现（无账号 `00 40 0e` 计算机广播）。
2. **双向文件收发**：支持手机 → 电脑自动接收（`mcl native-serve`）以及电脑 → 手机主动发送（`mcl native-send`），两个桌面客户端均接入同一套 Rust 核心。
3. **跨设备剪贴板同步**：支持 `universalClipboard` 编解码与 macOS / Windows 系统剪贴板双向同步（`mcl native-clipboard` 及内置于 `native-serve`），具备密码管理器/敏感内容过滤与防回环机制。
4. **投屏/镜像**：使用 Rust 实现投屏协议和会话逻辑，平台负责窗口与媒体输出。


---

## 2. 严格边界与红线

- **不要构建 Android 伴侣 App**：手机端必须直接使用系统原生小米互传/互联能力，不要引入 `android/` 目录或自建私有协议伴侣端。
- **严禁提交敏感与厂商资产**：不要向仓库提交任何厂商二进制、framework、抓包文件（`.pcap`/`.pcapng`）、真实账号凭据、token、设备私钥或个人日志；也不要提交 `.DS_Store` 或临时构建产物。
- **严禁绕过安全与权限边界**：仅做协议互操作，不绕过系统认证、钥匙串（Keychain）、App-Group 边界、macOS TCC 权限或反爬/验证码限制。
- **诚实区分验证层级**：报告结果时必须明确区分：
  - 单元测试 / 真实本地 Socket 双端集成测试通过；
  - 协议互操作边界与参考向量测试通过；
  - 真实 Xiaomi 手机现场操作验收（未做现场真机交互的步骤绝不宣称已真机通过）。

---

## 3. 仓库结构与 Crate 职责

### 跨平台边界（强制）

- **所有可在 macOS、Windows 或其他客户端共用的代码必须使用 Rust 实现。** 仅有一个平台在调用时也适用。协议解析、业务规则、状态机、合并与缓存策略、重试、配置默认值和媒体调度均属此列。
- Swift 和 Windows 客户端只负责界面、系统 API、权限、硬件适配和必要的数据转换。不得在客户端或 FFI 层另写一份共用算法。平台差异通过明确的适配接口隔离。
- 修改现有平台端共用逻辑时，同步迁入合适的 Rust crate，删除重复实现。为共用行为添加 Rust 测试，跨语言接口变更须同步两份 C 头文件、绑定和平台回归测试。
- 详见[跨平台职责表和迁移清单](docs/cross-platform.md)。分别说明各平台的编译、自动化测试和真机验证状态。


```text
apps/desktop-gpui/  GPUI 纯 Rust Windows 托盘壳（进程内驱动协议栈，浅深双主题，
                    内嵌扫码登录 + Cert 签发闭环；构建见其 README 与 build.ps1）

crates/
  mc-proto/         纯 wire 编解码：mDNS AppData、KCP、Hello/Keepalive、Kind-17/41、
                    ChannelFrame、Express TLV、FileSendProtocol Protobuf
  mc-discovery/     _lyra-mdns._udp 多网卡广播（Responder）与浏览（Browser）
  mc-identity/      设备密钥（P-256）、ECDH + HKDF-SHA256、RecordKey、二级通道加密（81 04 / 82 58）
  mc-transport/     UDP/KCP 可靠传输、分片重组（frg 递减）、保活 v5 应答
  mc-express/       ExpressChannel 多连接 AES-GCM TCP 实时数据面（ExpressDataServer / ExpressDataClient）
  mc-clipboard/     dist_clipboard BroadcastCodec / MimeMapper 与零 unsafe macOS 剪贴板桥接
  mc-ble/           FC66 蓝牙广播解析，扫描由平台提供
  mc-core/          跨平台业务规则、设备管理、通知中心策略、更新检查与传输进度
  mc-mirror/        投屏协议与媒体解封装
  mc-ffi/           面向平台客户端的 C ABI 绑定（含通知中心与传输审批）
  mc-daemon/        mcl 唯一可执行文件（CLI、native-serve/send/clipboard、receive-probe、launchd）
macos/
  MiConnectLite/    macOS 原生菜单栏应用（SwiftUI）与 MiConnectMirror 投屏窗口进程
scripts/
  build-macos-app.sh       一键编译 Rust 静态库、SwiftUI App 与生成 .app Bundle
  generate-app-icon.swift  生成 macOS 应用图标资产目录（最大 512×512）

tools/
  windows/setup-firewall.ps1   Windows 网络放行（专用网络切换 + 防火墙规则，
                               需管理员运行一次）

```

---

## 4. 纯 Rust 原生协议栈速查

修改协议层代码前，先核对以下线缆层次：

1. **发现层（`mc-discovery` + `mc-proto::discovery`）**
   - 服务名 `_lyra-mdns._udp.local.`，SRV 端口固定 `5353`。
   - 无账号计算机广播格式 `00 40 0e ...`，实际 UDP/KCP 监听端口以大端 `u16` 位于偏移 `20..22`（带账号哈希 `00 41 0e` 位于 `22..24`）。
   - 多网卡 macOS 发送 mDNS 多播必须逐接口设置 `IP_MULTICAST_IF`（见 `mc-discovery/src/socket.rs`）。
2. **主链路（`mc-transport` + `mc-proto::{kcp,hello,announce,logical}`）**
   - UDP/KCP 会话固定 `conv = 0x12345678`，长报文按 `frg` 递减分片，单包上限 ~1400 字节。
   - `Hello` 与保活均使用 `kind = 9` 信封：发起端 `role=1, body_field=3`，应答端 `role=2, body_field=4`；保活应答必须使用 `variant = 5`（`build_pong_v5`），且不可把 `Hello` 误当保活吞掉。
   - Kind-17 逐轮交互（全程回显 `sent_at` 事务 ID）：`Offer` → `OfferAck`（31B）→ `Status` → `SignedOut(203)`（59B）→ `ECDH P-256 + 32B random`（154B）→ `HKDF-SHA256` 派生 `RecordKey` → 保护态 `ConnectionRequest`（携带 `UserInfo` field 10 `PortRequest`）→ 保护态响应（status 0）→ 保护态 ACK（`08 03 22 00`）→ Kind-41 `PortResponse`。
3. **二级服务通道（`mc-identity::socket_crypto` + `mc-proto::channel`）**
   - 明文协商：客户端发 selector `0`（`SocketNegotiation`，54B），服务端回 selector `4`（`SocketNegotiationResponse`，42B，`mtu = 65280`）。
   - 协商完成后启用双层保护：内层 `ChannelFrame`（selector `1` = Bytes，selector `5` = Message）经 `FragmentUtils` 封装为 `82 58`（密钥 `user_secret_key = SHA-256(KEY_AGREEMENT_SALT || initiator_random || responder_random)`），外层经 `SocketPacket` 封装为 `81 04`（密钥 `PortRequest.transport_key`）。
4. **文件传输（`mc-proto::{express_frame,file_send}` + `mc-express::live`）**
   - 控制面（二级通道内）：`TlvHandshake`（selector `1`，108B，携带 TCP `data_port`、16B 随机 AES-128-GCM `trans_key`、`data_conns = 8`）、`TlvByteStream`（selector `2`，61,440B 分块承载 `FileSendProtocol`）、`TlvStreamSnd`（selector `3`）、`TlvStreamRcvBegin`（selector `4`，54B）、`TlvStreamRcvEnd`（selector `5`，54B）。
   - 数据面（最多 8 条并发 TCP）：每条记录为 10 字节头（6 字节全零 + 4 字节大端长度）+ `AES-128-GCM(nonce 12B || tag 16B || ciphertext)` 加密的 `TlvStreamlet`（selector `256`）。未使用的空闲连接关闭前可能发送 6 字节全零，接收端必须静默忽略。落盘需先写临时文件、校验完整连续区间与 SHA-256 后再以无覆盖方式原子发布（`hard_link` + `remove_file`）。
5. **剪贴板（`mc-clipboard`）**
   - 服务名 `com.milink.service:universalClipboard`，话题名 `topic.name:universalClipboard`。
   - `BroadcastCodec`：`base[0] = (version << 1) | needs_channel_pull`（最低位 `0` = 短文本内联在 `extend`，上限 `3072` 字节；`1` = 需走通道拉取），`base[1..]` 为 `MimeMapper` 单字节 MIME 编码（如 `236:text/universal`、`237:text/universal-html`、`239:text/universal-both-text-html`）。
   - macOS 桥接保持零 `unsafe`（`pbpaste`/`pbcopy` + `LC_CTYPE=UTF-8`），变更时通过 JXA 检查 `NSPasteboard` 跳过 `ConcealedType` / `TransientType` / `AutoGeneratedType` / `com.xiaomi.universalClipData`，并用 SHA-256 去重避免回环。
6. **设备类型与手机互传卡片展示（`device_type` = `lyraDeviceType`）**
   - `mc_proto::platform::default_lyra_device_type()` 在 macOS 上默认返回 `14`（`TYPE_COMPUTER`，MacBook），在 Windows / Linux 上默认返回 `21`（`TYPE_OTHER_PC`，Windows 笔记本，纯局域网双向互传实测通过），并通过 `set_lyra_device_type()` 支持在双端设置页自由切换 6 种纯局域网可用的计算机类型（`21` / `14` / `13` / `15` / `16` / `17`）。已登录时切换会自动按新类型重签 `Cert3`，确保 mDNS、`Hello`、`TrustedDeviceInfo` 与相机 `distributedHardware` 保持一致；PC 类型（`4` / `21`）在 `miLyraShareTransfer` 上使用 `TRUST_MISHARE (48)`。实测 HyperOS 对 `TYPE_PC (4)`（小米笔记本）在手机 → 电脑互传时硬性要求并发 Wi-Fi Direct P2P，纯局域网下会返回 `LOGI_CONN_DISCONNECT reason = 36018 (MISHARE_P2P_CONFLICT)`（手机提示「设备正忙」），因此现已暂时从设置页可选项中移除 `4`（`mc-proto::discovery` 仍保留对远端 `4` 的解析兼容），详因与 Wi-Fi Direct P2P 跨网直连可行性分析见 [`docs/wifi-direct-p2p.md`](docs/wifi-direct-p2p.md)。通知同步是例外：接收通知的 Mesh 帧仍使用 `TYPE_PAD (2)` + `NotificationTrans`，投屏/相机打开前暂停同账号 Mesh、关闭媒体窗口后恢复。
   - 手机同账号卡片标题是 `Resources.getString(global_my, getDeviceModelName(device))`，**不是**广播名/nickname；「设置 → 本机广播名称」改不了它，仅可通过切换 `lyraDeviceType` 改变手机端映射的机型与图标。详见 [小米互传设备卡片：名称、图标与设备类型](docs/mishare-device-identity.md)。

---

## 5. 代码规范与验证命令

- **Rust 工具链**：Edition 2024，使用最新 stable，不设 `rust-version` 下限。
- **Workspace Lints**（见根目录 `Cargo.toml`）：
  - `missing_docs = "warn"`（所有 `pub` 项必须写文档注释）
  - `unsafe_code = "warn"`（默认避免新增 `unsafe`）
  - `unused_must_use = "deny"`
  - `clippy::all = "warn"`、`clippy::pedantic = "warn"`
- **依赖管理**：默认使用 `--locked`，优先复用 `Cargo.toml` 中已有的 workspace 依赖，避免引入不必要的第三方 crate。
- **Cargo 目标目录**：使用默认 cargo 构建配置，不要强行覆盖 `--target-dir` 到临时目录（避免与本机自定义 cargo 锁机制冲突）。

提交代码前必须全部通过：

```sh
cargo fmt --all --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace
cargo build --release --locked -p mc-daemon
```

Windows 上可用一键门禁（额外覆盖 `apps/desktop-gpui` 独立 workspace 的
fmt/clippy/test）：

```powershell
powershell -ExecutionPolicy Bypass -File gate.ps1
```

GitHub Actions 中，`.github/workflows/release.yml` 只在 `v*` tag 或手动触发时做四平台构建发布（macOS arm64 / x86_64、Windows x86_64 / ARM64），标签发布不运行测试套件；完整检查在本地通过 `gate.ps1` / `scripts/check-structure.sh` 执行，不随每次推送自动跑测试。发版时先同步根 `Cargo.toml`、`apps/desktop-gpui/Cargo.toml`、macOS `APP_VERSION` / `fallbackVersion`、workflow 默认版本与文档版本号，再在根目录 `CHANGELOG.md` 写入 `## [x.y.z] - YYYY-MM-DD` 章节；tag 发布时 `release.yml` 通过 `taiki-e/create-gh-release-action` 读取该章节作为 GitHub Release 说明，不再维护 `docs/release-notes/`。

### Windows 构建约定

- GPUI 壳的构建**必须**走 `apps/desktop-gpui/build.ps1`（初始化 MSVC 环境、
  固定产物到 ASCII 路径 `C:\mcl-target`、按 profile 切换 aws-lc-sys 汇编）。
- `build.ps1` 支持 `-Release` / `-Test` / `-Clean` 开关。
- PowerShell 脚本必须以 **UTF-8 BOM** 保存，且 `param()` 块内最后一项不得带
  尾逗号，注释中避免出现花括号（PowerShell 5.1 解析器限制）。
- GPUI 壳的界面改动必须跑 `cargo test --locked --features headless-tests`（在
  `apps/desktop-gpui` 下）：它用 gpui 的 TestAppContext 无头绘制真实面板并断言
  几何与点击命中。不要弹出真实窗口或截图去验证界面（会打断用户）。

> 说明：在 macOS 本地网络隐私受限的测试进程中，向 `224.0.0.251:5353` 发送 mDNS 多播可能返回 `EHOSTUNREACH`（Errno 65）；涉及真实局域网多播的测试需像 `mc-discovery/src/browser.rs` 那样兼容受限宿主环境，而核心协议与双端收发测试应通过本地 `127.0.0.1:0` 真实 Socket 闭环验证。

### macOS App 构建与打包

发布版在 Apple Silicon 上使用 macOS 27 与 Xcode 27 构建，在 Intel 上使用 macOS 26 与 Xcode 26 构建。应用可运行于 macOS 14.0 及以上，原生 Liquid Glass 界面需要 macOS 26 及以上。本地构建另需最新稳定版 Rust。

```sh
./scripts/build-macos-app.sh
open target/macos/MiConnectLite.app

# 本地调试
./scripts/build-macos-app.sh --debug
open target/macos/debug/MiConnectLite.app

# 指定架构或版本号打包
./scripts/build-macos-app.sh --arch arm64 --version 0.3.0

# 在 Apple Silicon 上使用已安装的 macOS 26 SDK 交叉构建 Intel 版
./scripts/build-macos-app.sh --arch x86_64 --sdk /path/to/MacOSX26.sdk --out-dir target/macos/x86_64
```

---

## 6. 原生 CLI 与真机调试注意

```sh
# 独立原生后台（mDNS 广播 + 自动收文件 + 剪贴板通道）
./target/release/mcl native-serve --name "MacBook" --dir ~/Downloads

# 自动发现并向局域网内的小米设备发送文件
./target/release/mcl native-send ~/Desktop/test.jpg
./target/release/mcl native-send --to <did|name|ip:port> ~/Desktop/test.jpg

# 独立原生双向剪贴板同步
./target/release/mcl native-clipboard --to <did|name|ip:port>
```

### 常用 CLI 命令速查

| 命令 | 作用 |
| --- | --- |
| `mcl login [--open] [--no-enroll] [--force]` | 通过小米 Passport 扫码独立登录并签发设备证书 |
| `mcl cert-enroll` / `cert-status` / `account` | 签发 / 查看本机小米 CA 证书与账号凭据（脱敏） |
| `mcl native-serve [--dir PATH] [--name NAME] [--no-clipboard] [--notify] [--connect IP:PORT]` | 启动独立原生后台服务。可选通知订阅与主动连接，命令行不打印消息正文 |
| `mcl native-send [--to <did\|name\|ip:port>] <文件...>` | 通过纯 Rust 原生协议向小米设备发送文件 |
| `mcl native-clipboard [--to <did\|name\|ip:port>]` | 运行独立的双向原生剪贴板同步 |
| `mcl native-mirror [--to <did\|name\|ip:port>]` | 运行独立的 `LiveScreen` 投屏探测 |
| `mcl discover [--seconds N]` | 浏览局域网内 `_lyra-mdns._udp` 小米设备 |
| `mcl config [--init]` | 查看或生成默认配置文件（`~/.config/mcl/config.toml`） |
| `mcl plan` / `crates` / `version` | 查看里程碑、workspace crate 清单与版本 |

### 原生 CLI 使用与排错

- **首次启动**：macOS 应用需要在系统弹窗中授予 **本地网络** 与 **蓝牙** 权限，才能通过 mDNS 与 BLE 发现同一局域网内的小米手机。
- **退出官方 App**：使用 `MiConnectLite.app` 或 `mcl native-*` 前，请确保官方「小米互联服务.app」已完全退出，避免双方竞争 mDNS 身份与 UDP/TCP 端口。
- **手机列表看不到 Mac**：确认手机与 Mac 在同一 Wi-Fi 局域网、手机已亮屏，且系统设置中已允许 `MiConnectLite` 使用「本地网络」权限。
- **`~/Downloads` 写入权限（TCC）**：macOS 的「文件与文件夹」隐私保护可能拦截后台进程写入 `~/Downloads`。如遇 0 字节写入失败，请在 **系统设置 → 隐私与安全性 → 文件与文件夹 / 完全磁盘访问** 中授权，或在设置/参数中改用 `--dir ~/MiConnect`。
- **长文本 / 图片剪贴板**：当前原生剪贴板已支持短文本（≤ 3072 B）通过 `00150323` `MessageCenter` 实时广播；超长文本与图片懒加载拉取仍在持续完善中。

真机调试提醒：
- 运行 `native-serve` / `receive-probe` 与真机互通前，先确认官方「小米互联服务.app」已完全退出（避免与本机竞争监听与 mDNS 身份）。
- 若本机同时启用了旧版 `dev.mcl.daemon`（launchd），注意区分它的日志与设备名，避免在手机分享面板混淆目标。
- 写入 `~/Downloads` 受 macOS TCC 保护，后台运行时如遇 0 字节写入失败，需授权文件访问或改用 `--dir ~/MiConnect`。

---

## 7. Git 提交与分支规范

- **小步提交**：每完成一个独立小功能、修复或文档阶段就提交一次 commit，保持变更聚焦、可回溯。
- **中文提交信息**：所有 commit message 使用简洁明确的中文（例如 `实现 mc-express 多连接加密 TCP 实时收发数据面`）。
- **合并到主分支**：阶段开发与全量验证通过后，及时合并到 `main` 主分支并保持工作树干净。
