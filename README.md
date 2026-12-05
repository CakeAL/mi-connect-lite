# mi-connect-lite

> **非官方项目。** 这是一个独立的互操作项目，与小米公司无关，也不受其认可或支持。仓库不分发任何厂商二进制、抓包、凭据或资源；协议事实均来自作者自有设备上的观察。配对/信任部分不做绕过，只实现标准 CPace 客户端，把信任决定留给设备所有者。

用 Rust 独立实现的小米互联（HyperConnect / Lyra）macOS 后台服务，核心目标是**完全不运行 Electron、不依赖官方「小米互联服务.app」，也不要求手机端安装任何第三方伴侣 App**，直接与 HyperOS 系统自带的「小米互传」与跨设备剪贴板互通：

1. **独立账号登录与云端证书签发**：支持 `mcl login` 通过小米 Passport 扫码独立登录并签发本机 P-256 设备的 `Cert2`/`Cert3`（亦兼容读取已安装官方 App 的 macOS 登录钥匙串），实现同账号免确认互认（`trust_level = 10`）。
2. **双向原生文件收发**：支持手机 → Mac 自动接收（`mcl native-serve`）以及 Mac → 手机免确认发送（`mcl native-send`）。
3. **跨设备剪贴板同步**：支持 `00150323` `MessageCenter`（`topic.name:universalClipboard`）与 `BroadcastCodec` 编解码，内置 macOS 密码管理器敏感类型过滤与 SHA-256 防回环（`mcl native-clipboard` 及内置于 `mcl native-serve`）。
4. **投屏/镜像**：暂不实现，留待后续里程碑规划。

---

## 快速开始：独立纯 Rust 原生模式（推荐，无需官方 App）

```sh
# 1. 编译 Release 二进制
cargo build --release --locked -p mc-daemon

# 2. 独立扫码登录小米账号并自动签发本机 Cert2/Cert3（写入 ~/.config/mcl/account.json 与 identity.json，0600 权限）
#    （如果本机已登录过官方「小米互联服务.app」，也可以直接运行 `./target/release/mcl cert-enroll` 复用钥匙串凭据）
./target/release/mcl login --open

# 3. 启动独立原生后台服务（同账号 00 41 0e mDNS 广播 + 自动收文件 + 00150323 剪贴板桥接）
./target/release/mcl native-serve --name "MacBook" --dir ~/Downloads

# 4. 自动发现局域网内的小米设备并发送文件（同账号下手机端自动接收，无需手动点击确认）
./target/release/mcl native-send ~/Desktop/a.jpg ~/Desktop/note.txt
# 或显式指定设备 DID / 名称 / IP:端口
./target/release/mcl native-send --to 192.0.2.10:35863 ~/Desktop/a.jpg

# 5. 与对端建立原生跨设备剪贴板同步（含密码管理器敏感内容过滤与防回环）
./target/release/mcl native-clipboard --to <did|name|ip:port>
```

### macOS 菜单栏 App（SwiftUI + `mc-ffi` 静态库）

提供纯原生 macOS 菜单栏客户端 `MiConnectLite.app`（通过 C-ABI 静态库 `crates/mc-ffi` 直接调用 Rust 原生协议栈），支持：

- **小米账号扫码登录与凭据记录**：内嵌 Passport 二维码渲染，扫码后保存至 `~/.config/mcl/account.json`（`0600`）并自动签发 `Cert2`/`Cert3`。
- **一键收发与设备发现**：后台常驻单一 UDP 套接字同步文件接收与同账号 `00150323` 剪贴板，点击刷新附近小米设备并发送文件。
- **零子进程跨设备剪贴板同步**：macOS 端直接通过进程内 `NSPasteboard.general.changeCount` 监听与写入（不定时拉起 `pbpaste`/`osascript`），支持连续多次复制递增 `sequenceId` 与静态 `topic_id = 2` 解码。
- **拖拽文件自动弹出接收框**：在 Finder/桌面任意拖拽文件时，菜单栏顶部自动弹出悬浮接收框，松开即发送到所选（或自动发现的）小米手机。

```sh
./scripts/build-macos-app.sh
open target/macos/MiConnectLite.app
```

> **验收说明**：
> - **已真机实测通过（HyperOS 手机）**：纯 Rust 原生发现（无账号 `00 40 0e` 与同账号 `00 41 0e`）、小米云端 `Cert2`/`Cert3` 签发、四步同账号 `AccountPairHandshake`（`trust_level = 10`）、手机 → Mac 原生文件接收（SHA-256 一致）、Mac → 手机同账号免确认文件发送（SHA-256 一致）、`00150323` `SyncFrame`/`TrustedGroupInfoFrame` 在线可信设备注册以及 Mac → 手机 `MessageCenter` `topic.name:universalClipboard` 剪贴板送达手机 `UniClipClient`。
> - **单元测试 / 本地真实 Socket 双端闭环通过**：`mcl login` Passport 扫码接口拉取与解析、`00150323` 双向剪贴板回环同步、多文件加密收发与敏感剪贴板过滤（`mcl login` 完整手机扫码确认与手机主动复制 → Mac 方向可在亮屏解锁状态下现场复测）。

---

## 当前能力状态

| 能力 | 状态 |
| --- | --- |
| 独立账号扫码登录（`mcl login`） | ✅ 支持 Passport 扫码登录并保存至 `~/.config/mcl/account.json`（`0600`），实时接口格式已核验，单元测试全通过 |
| 云端证书签发（`mcl cert-enroll`） | ✅ 真机实测：独立生成 P-256 密钥并签发小米 CA `Cert2`/`Cert3` 存至 `~/.config/mcl/identity.json` |
| 同账号设备互认（`00 41 0e` + `AccountPairHandshake`） | ✅ 真机实测：手机端识别为同账号可信设备（`trust_level = 10`） |
| 纯 Rust 原生文件接收（手机 → Mac，`mcl native-serve`） | ✅ 真机实测：手机系统「小米互传」直传 Mac，落盘文件 SHA-256 一致 |
| 纯 Rust 原生文件发送（Mac → 手机，`mcl native-send`） | ✅ 真机实测：同账号免确认发送至手机 `Download/MiShare/`，SHA-256 一致 |
| 纯 Rust 原生跨设备剪贴板（`mcl native-clipboard` / `native-serve`） | ✅ 真机实测 Mac → 手机 `UniClipClient` 接收；双端真实 Socket 双向回环测试通过 |
| 过渡后端（厂商 SDK 无 Electron 接收，`mcl serve`） | ✅ 保留兼容：照片和 250 MB 视频均完整落盘、哈希一致 |
| 投屏/镜像/摄像头/热点 | ⬜ 暂不实现（后续再规划） |

已验证的接收场景：官方 App 完全退出、独立 host 未登录（`getAccountStatus.loggedIn=false`），手机发送照片和视频都能自动接收。**接收不需要小米账号密码，也不需要先在官方 App 里登录一次**；这台 Mac 的设备身份/信任材料来自官方 App 以前的使用记录。

资源占用（接收完 250 MB 视频后的实测）：

| 进程 | 常驻内存 | 累计 CPU | 空闲 CPU |
| --- | ---: | ---: | ---: |
| `mcl`（Rust 守护进程） | ~4 MB | ~10 ms | ~0% |
| `node`（厂商 SDK 桥） | ~68 MB | ~123 ms | ~0% |

对比官方 Electron 版约 24% CPU、多个渲染进程。

---

## 工作原理（无 Electron）

`mcl serve` 是一个 Rust 守护进程，它做四件事：

1. 启动一个**无界面**的 Node 子进程，加载已安装的 `小米互联服务.app` 里的 `hyperconnect_addon.node`；
2. 通过 stdin 发 RPC、通过私有 Unix socket 收响应和事件（厂商 SDK 会往 stdout 乱写日志，所以协议不共用 stdout）；
3. 用小段 CFRunLoop 泵消费进程主队列，让 `transferArrived`、`transferProgress`、`transferStateChanged` 等异步事件真正到达；
4. 收到传输请求后按配置自动 `respondToTransfer(accept)`，厂商 SDK 负责把文件写到接收目录，Rust 侧报告结果。

纯 Rust 栈（`mc-discovery`、`mc-transport`、`mc-express`…）仍在并行开发，但短期内不太可能完全替换厂商 SDK；接收路径会继续以厂商 SDK 为主，命令和配置保持不变。

---

## 快速开始

### 1. 编译 Release

```sh
cargo build --release
```

产物：`target/release/mcl`。`mcl install` 会把服务固定到执行安装时这个二进制的**绝对路径**，所以建议把它放到稳定位置，或在移动后重新执行 `mcl install`。

### 2. 首次检查

```sh
./target/release/mcl doctor
```

正常应看到 SDK 版本、`interconnect=true`、账号未登录、设备列表。如果 `interconnect=false`，说明厂商 SDK 的隐私协议状态未同步；本机已同意过官方 App 的隐私协议时，可显式补写一次：

```sh
./target/release/mcl doctor --accept-privacy
```

### 3. 安装为后台服务（推荐）

```sh
./target/release/mcl install
./target/release/mcl status
tail -f ~/Library/Logs/mcl/mcl.log
```

`install` 会：

- 写入 `~/Library/LaunchAgents/dev.mcl.daemon.plist`
- 通过 launchctl 加载服务
- 以 `mcl serve` 常驻，登录自启、SDK 子进程退出后自动重启
- 自动接收文件，保存到 `~/Downloads`（默认）

卸载：

```sh
./target/release/mcl uninstall
```

### 4. 前台调试（可选）

```sh
# 自动接收，保存到默认目录
./target/release/mcl receive --auto-accept

# 指定接收目录 / 限时运行
./target/release/mcl receive --auto-accept --dir /tmp/mcl-inbox --seconds 600

# 需要手动确认时（不加 --auto-accept）
./target/release/mcl receive
./target/release/mcl pending
./target/release/mcl accept <operation-id>
./target/release/mcl reject <operation-id>
```

---

## 配置

配置文件默认在 `~/.config/mcl/config.toml`：

```toml
# mcl configuration
# created by `mcl config --init`

[identity]
did = "0F1E2D3C"

[receiving]
# 接收文件保存目录，默认 ~/Downloads
directory = "~/Downloads"

[discovery]
interval_ms = 2000

[hyperconnect]
# 是否在 serve 中启用厂商 SDK 后端
enabled = true
# true = 收到就自动接收；false = 等 mcl accept
auto_accept = true
# mcl send 等待传输结束的默认超时（秒）
send_timeout_seconds = 300
```

- 默认保存路径：**`~/Downloads`**
- `mcl config` 查看当前配置，`mcl config --init` 生成默认文件
- `--config <path>` 可以让 `serve` / `receive` / `send` 使用其他配置文件

---

## 常用命令

| 命令 | 作用 |
| --- | --- |
| `mcl doctor [--json] [--verbose]` | 检查厂商 SDK、隐私状态、账号、平台能力、设备 |
| `mcl doctor --accept-privacy` | 显式同步隐私协议状态（一次） |
| `mcl devices [--wait N] [--json]` | 列出可接收文件的手机 |
| `mcl receive [--auto-accept] [--dir PATH] [--seconds N]` | 前台接收 |
| `mcl pending [--json]` | 列出未完成的传输 |
| `mcl accept <operation-id>` | 接受挂起的接收 |
| `mcl reject <operation-id>` | 拒绝挂起的接收 |
| `mcl send --to <device-id> <文件...>` | 发送文件（实验） |
| `mcl serve [--once] [--verbose]` | 后台服务主体（launchd 调用） |
| `mcl install` / `uninstall` / `status` | 安装 / 卸载 / 查看 launchd 服务 |
| `mcl config [--init]` | 查看 / 生成配置 |
| `mcl discover [--seconds N]` | 纯 Rust mDNS 浏览 lyra 设备 |
| `mcl plan` / `crates` | 里程碑 / crate 清单 |

发送示例：

```sh
./target/release/mcl devices
./target/release/mcl send --to 1A2B3C4D ~/Desktop/a.jpg
```

---

## 日志与排错

- 服务日志：`~/Library/Logs/mcl/mcl.log`
- 前台接收直接输出到终端
- 厂商 SDK 的诊断默认不打印；加 `--verbose` 可以看

**钥匙串密码弹窗**

厂商 SDK 每次新起进程会尝试读官方 App 的钥匙串物料，macOS 会弹窗。接收**不需要**这个密码：

- 点「拒绝」即可，host 保持未登录，接收不受影响
- 常驻服务只启动一次，不会反复弹
- 如果拒绝后手机看不到 Mac（设备身份变化），再点一次「始终允许」；这是 macOS 的本地钥匙串授权，不是小米账号登录

**手机列表看不到 Mac**

- 官方 App 必须完全退出（同时开两个 host 会竞争）
- 手机和 Mac 在同一 Wi-Fi、手机亮屏
- `mcl doctor` 确认 `interconnect=true`
- 手机分享面板重新打开，不要用旧缓存

**`~/Downloads` 写入失败**

macOS 的「文件与文件夹」隐私保护可能拦住后台进程：

- 系统设置 → 隐私与安全性 → 文件与文件夹 / 完全磁盘访问，允许 `mcl`（以及它启动的 `node`）
- 或把 `receiving.directory` 改成不受 TCC 保护的目录（例如 `~/MiConnect`）

**发送功能**

`mcl send` 依赖 `mcl devices` 能看到手机；当前 host 未登录，发送是否可用还要真机验收。

---

## 环境变量

| 变量 | 作用 |
| --- | --- |
| `MCL_APP` | 覆盖官方 App bundle 路径（默认 `/Applications/小米互联服务.app`） |
| `MCL_NODE` | 指定 Node 可执行文件（默认在 PATH / Homebrew / nvm 中找 arm64） |
| `MCL_STATE_DIR` | 桥脚本、编译出的 pump、控制 socket 的目录（默认 `~/Library/Application Support/mcl`） |
| `MCL_LOG_DIR` | SDK 日志与 `mcl.log` 的目录（默认 `~/Library/Logs/mcl`） |

调试时可以把 `MCL_STATE_DIR` / `MCL_LOG_DIR` 指到临时目录，避免污染真实配置。

---

## 仓库结构

```
crates/
  mc-proto/        纯 wire codec：TLV、帧头、mDNS appdata、KCP、Express
  mc-discovery/    _lyra-mdns._udp 浏览与广播
  mc-identity/     设备身份、账号、token、DM 通道、CPace
  mc-transport/    UDP/KCP、可靠传输、帧加密、重组
  mc-channel/      服务通道生命周期
  mc-express/      文件传输 ExpressChannel
  mc-clipboard/    剪贴板桥：dist_clipboard BroadcastCodec / MimeMapper 与 macOS 防回环桥接
  mc-ble/          CoreBluetooth 扫描 FC66 广播
  mc-hyperconnect/ 过渡后端：定位厂商 SDK、Node 桥、主队列泵、传输跟踪
  mc-daemon/       mcl 二进制（CLI、launchd、控制 socket）
```

开发验证：

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets
cargo test --workspace
```

---

## 已知限制与待完善项

- **`~/Downloads` TCC 权限**：macOS 的「文件与文件夹」隐私保护可能拦截后台进程写入 `~/Downloads`，如遇 0 字节写入失败需在系统设置授权或改用 `--dir ~/MiConnect`。
- **无图形界面 / 系统通知**：当前为纯 CLI / 后台守护进程，收发记录输出到终端或日志。
- **长文本/图片剪贴板拉取**：当前原生剪贴板已打通短文本（≤ 3072 B）通过 `00150323` `MessageCenter` 实时广播；超长文本/图片懒加载拉取（`com.milink.service:universalClipboard`）待后续补齐。
- **平台范围**：当前主要面向 macOS；纯 Rust 原生协议层不依赖官方 App，但剪贴板桥接当前基于 macOS `pbpaste`/`pbcopy`。
- **投屏/镜像/摄像头/热点**：依赖官方私有渲染与权限栈，当前不在范围内。

---

## 研究资料

- [过渡方案与实现记录](docs/hyperconnect-addon-backend.md)
- [互操作现状与剩余工作](docs/next-steps.md)
- [官方 App 的协议逆向记录](docs/exploration-report.md)
- [旧 MiShare PC 模式协议（另一套栈）](docs/research-tandem.md)
- [早期逆向笔记](docs/research-chatgpt.md)

## License

MIT。
