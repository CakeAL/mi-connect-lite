# mi-connect-lite

> **非官方项目。** 这是一个独立的互操作项目，与小米公司无关，也不受其认可或支持。仓库不分发任何厂商二进制、抓包、凭据或资源；协议事实均来自作者自有设备上的观察。配对/信任部分不做绕过，只实现标准 CPace 客户端，把信任决定留给设备所有者。

用 Rust 重写小米互联（HyperConnect / lyra）的后台服务，目标是**完全不运行 Electron，也不依赖小米互联服务 App**，让手机与 Mac 原生互认并完成：

1. 接收手机「小米互传」发来的文件（纯 Rust 原生全栈 `mcl native-serve` 已打通，同时保留厂商 SDK 过渡后端 `mcl serve`）
2. Mac → 手机发送文件（纯 Rust 原生发送 `mcl native-send` 已实现并通过双向真实 Socket 集成测试）
3. 跨设备剪贴板同步（纯 Rust `mc-clipboard` 编解码、防回环 macOS 剪贴板桥接与 `mcl native-clipboard` / `mcl native-serve` 已实现）
4. 投屏/镜像暂不实现，留待后续扩展

---

## 独立纯 Rust 原生模式（无需安装小米互联服务 App / 无需手机装 App）

```sh
# 1. 启动独立原生后台服务（mDNS 广播 + 自动接收文件 + 剪贴板通道桥接）
./target/release/mcl native-serve --name "MacBook" --dir ~/Downloads

# 2. 自动发现局域网内的小米设备并发送一个或多个文件
./target/release/mcl native-send ~/Desktop/a.jpg ~/Desktop/note.txt
# 或显式指定设备 DID / 名称 / IP:端口
./target/release/mcl native-send --to 192.0.2.10:35236 ~/Desktop/a.jpg

# 3. 与对端建立原生剪贴板同步通道（含密码管理器敏感类型过滤与防回环）
./target/release/mcl native-clipboard --to <did|name|ip:port>
```

> **验收说明**：纯 Rust 原生栈的 mDNS 无账号广播、KCP 握手、P-256 ECDH + HKDF-SHA256 逻辑认证与二级端口协商已在真实 Xiaomi 16 上验证；二级通道双层加密（`81 04` + `82 58`）、`miexpress` `TlvHandshake` / 多连接 AES-128-GCM TCP 数据面、`FileSendProtocol` 自动应答与 `universalClipboard` 编解码已按本机实测日志字节对齐，并在真实 UDP/TCP 双端集成测试中全链路通过；真机最终收发文件与跨设备剪贴板实测请在手机端点击系统分享/复制后现场确认。

---

## 为什么用它

- **不再常驻 Electron。** 官方「小米互联服务」是 Electron 应用，常驻时约 24% CPU，大部分耗在 GPU/Renderer 进程；本项目后台只有 Rust 守护进程（~4 MB）+ 一个 Node 桥（~70 MB），空闲 CPU 接近 0%。
- **后台静默接收。** launchd 登录自启，无窗口、无界面、无托盘；手机发来的照片/视频自动确认并保存到 `~/Downloads`，不需要打开任何 App。
- **传输行为来自官方 SDK。** 发现、认证、通道、文件传输复用官方实现，和官方 App 的传输行为一致。
- **CLI 可调试。** `doctor` / `devices` / `receive` / `pending` 等命令可以前台排查，不依赖 UI。

**它只接管「接收文件」这一件事。** 投屏/镜像、摄像头、热点、同账号设备管理等功能仍然需要打开官方「小米互联服务」App；本项目不实现这些。剪贴板同步也还没做，短期不承诺。

---

## 当前状态

| 能力 | 状态 |
| --- | --- |
| 纯 Rust 原生发现与互认（`_lyra-mdns._udp`） | ✅ 真机验证：无账号 `00 40 0e` 广播可在 Xiaomi 16 系统分享面板列出 |
| 纯 Rust 原生文件接收（手机 → Mac） | ✅ 全链路代码已落地（`mcl native-serve` / `receive-probe --receive`），端到端集成测试通过，待真机分享最终验收 |
| 纯 Rust 原生文件发送（Mac → 手机） | ✅ 全链路代码已落地（`mcl native-send`），双端真实 Socket 多文件测试通过，待真机验收 |
| 纯 Rust 原生剪贴板同步 | ✅ `mc-clipboard`（`BroadcastCodec` + `MimeMapper` + macOS `pbpaste`/`pbcopy` + 敏感类型过滤 + 防回环）与 `mcl native-clipboard` 已落地并通过双端测试 |
| 过渡后端（厂商 SDK 无 Electron 接收） | ✅ 真机验证：照片（4.5 MB）和 250 MB 视频均完整落盘、哈希一致 |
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

## 当前遇到的问题

- **账号登录拿不到。** 独立 host 的 `getAccountStatus` 始终 `loggedIn:false`；官方登录态在 app-group keychain 和加密的 `storage.lyra` 里，登录还要求原生 UI。接收不需要登录，但发送、同账号设备列表等能力可能因此受限。
- **设备身份依赖官方 App 的历史记录。** 本机接收能成立，是因为官方 App 以前写入过设备身份/信任材料。全新 Mac 上没有这些材料时，手机是否愿意列出它还没有验证，大概率需要先用官方 App 完成一次绑定。
- **异步事件靠主队列泵。** 厂商 SDK 把传输事件投到 main dispatch queue，我们用 CFRunLoop 切片消费；这是过渡方案，App/SDK 升级后事件行为可能变化，需要重新验证。
- **钥匙串与文件夹权限弹窗。** 新进程会触发钥匙串读取弹窗（可以拒绝）；`~/Downloads` 受 macOS TCC 保护，后台服务首次写入可能需要授权，否则传输会在 0 字节处失败。
- **没有通知/UI。** 接收成功只写日志和文件；没有系统通知、历史记录或设置界面。
- **launchd 路径固定。** plist 指向执行 `mcl install` 时的绝对路径，移动或删除 release 二进制后需要重新安装。
- **仅覆盖 macOS arm64。** 依赖 arm64 Node 和 arm64 addon，Intel Mac、Windows、Linux 未适配。
- **长时间运行未 soak。** 睡眠唤醒、Wi-Fi 切换、App 升级后的恢复还没有系统验证。

## 不太可能实现的部分

- **完全脱离官方 App 的纯 Rust 全链路。** mDNS/KCP/身份/Express 已经有大量代码，但认证 transcript、会话密钥派生、channel open 等关键环节仍未完全闭环；把厂商 SDK 整体替换掉成本极高，短期内不现实，长期也不一定能做到。
- **账号登录 / 扫码配对 / 同账号能力。** 需要官方原生 UI 和 entitlement，独立二进制无法复用；不打算逆向绕过。
- **投屏/镜像、摄像头、热点、共享桌面等原生互联功能。** 这些依赖官方 App 的原生 UI、权限和渲染栈，本项目不做。
- **跨设备剪贴板。** 协议方向已有调研，但传输与 macOS 集成未开始，不列入近期目标。
- **Windows/Linux 版本。** 当前只面向 macOS arm64。

---

## 研究资料

- [过渡方案与实现记录](docs/hyperconnect-addon-backend.md)
- [互操作现状与剩余工作](docs/next-steps.md)
- [官方 App 的协议逆向记录](docs/exploration-report.md)
- [旧 MiShare PC 模式协议（另一套栈）](docs/research-tandem.md)
- [早期逆向笔记](docs/research-chatgpt.md)

## License

MIT。
