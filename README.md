# mi-connect-lite

> **非官方项目。** 这是一个独立的互操作项目，与小米公司无关，也不受其认可或支持。仓库不分发任何厂商二进制、抓包、凭据或资源；协议事实均来自作者自有设备上的观察。配对/信任部分不做绕过，只实现标准 CPace 客户端，把信任决定留给设备所有者。

用 Rust 重写小米互联（HyperConnect / lyra）的后台服务，目标是**不运行 Electron** 也能完成：

1. 接收手机「小米互传」发来的文件（**已实现并用真机验证**）
2. Mac → 手机发送文件（命令已实现，真机验收待做）
3. 跨设备剪贴板同步（未开始）

当前版本通过「Rust 守护进程 + 厂商 SDK 过渡」先把接收能力交付出来，纯 Rust 协议栈在同一仓库内继续推进，后续逐步替换 SDK。

---

## 当前状态

| 能力 | 状态 |
| --- | --- |
| 手机 → Mac 接收 | ✅ 真机验证：照片（4.5 MB）和 250 MB 视频均完整落盘、哈希一致 |
| 后台常驻自动接收 | ✅ launchd 用户服务，SDK 子进程退出自动重启 |
| Mac → 手机发送 | 🟡 `mcl send` 已实现，待真机验收 |
| 剪贴板同步 | ⬜ 未开始 |
| 纯 Rust 协议栈 | 🚧 mDNS / KCP / 身份 / Express 分阶段推进中 |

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

纯 Rust 栈（`mc-discovery`、`mc-transport`、`mc-express`…）仍在并行开发；等它完成，`mc-hyperconnect` 这一层会被替换，命令和配置保持不变。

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
  mc-clipboard/    剪贴板桥（未开始）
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

## 已知限制

- 接收依赖已安装的官方 App 及其 SDK；纯 Rust 接收仍在开发中
- 独立 host 未登录；`mcl send` 的真机路径未验收
- 首次在全新 Mac 上使用，设备身份/信任材料可能需要官方 App 先完成一次初始绑定（本机已具备）
- 长时间运行的内存/CPU、睡眠唤醒、Wi-Fi 切换后的恢复还需要 soak 验证

---

## 研究资料

- [过渡方案与实现记录](docs/hyperconnect-addon-backend.md)
- [互操作现状与剩余工作](docs/next-steps.md)
- [官方 App 的协议逆向记录](docs/exploration-report.md)
- [旧 MiShare PC 模式协议（另一套栈）](docs/research-tandem.md)
- [早期逆向笔记](docs/research-chatgpt.md)

## License

MIT。
