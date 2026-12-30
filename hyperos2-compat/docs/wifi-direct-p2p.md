# `TYPE_PC (4)` 实机发现与 Wi-Fi Direct P2P 跨网直连可行性研究

本文记录两个紧密相关的问题：

1. **实机排查结论**：为什么 `lyraDeviceType = 4`（`TYPE_PC`，小米笔记本）在纯局域网下「手机 → 电脑」互传会稳定触发 `reason = 36018 (MISHARE_P2P_CONFLICT)`（手机提示「设备正忙」），以及当前为什么先从设置页可选项中移除它。
2. **跨网直连可行性**：在不借助同一局域网的场景（例如电脑插有线网或连公司/校园隔离 Wi-Fi，手机走 4G/5G 流量，双方均不切换当前网络）下，在 Windows 与 macOS 上实现 Wi-Fi Direct P2P 传输的协议路径、系统 API 边界与分阶段方案。

> 本文仅讨论公开协议行为、OS 公开 API 与实机抓日志结论，不包含任何厂商二进制或私密凭据。

---

## 1. 实机发现：`TYPE_PC (4)` 与 `reason = 36018`

### 1.1 真机对比矩阵（Xiaomi 16 · HyperOS 4 · 纯局域网）

在同一台 Xiaomi 16 手机与同一局域网环境下，逐一切换本机 `lyraDeviceType` 并重签 `Cert3` 实测结果如下：

| `lyraDeviceType` | 手机互传卡片显示 | 手机 → 电脑 | 电脑 → 手机 | 妙享桌面 / 通知 / 剪贴板 |
| --- | --- | --- | --- | --- |
| `21`（`TYPE_OTHER_PC`） | 「我的 笔记本」+ Windows 图标（`ic_windows_pc`） | **正常**（`pcmanager:miLyraShareTransfer`） | **正常** | 正常 |
| `14`（`TYPE_COMPUTER`） | 「我的 MacBook」+ Mac 图标 | **正常**（`com.xiaomi.hyperConnect:miLyraShareTransfer`） | **正常** | 正常 |
| `13 / 15 / 16 / 17`（iMac 等） | 对应 Mac 机型 + Mac 图标 | **正常** | **正常** | 正常 |
| **`4`（`TYPE_PC`）** | 「我的 小米笔记本」 | **失败**：手机提示「设备正忙 — 尝试结束互联任务后重試」 | **正常** | 正常 |

### 1.2 线缆级证据

在 `miconnectlite.log` 中对比 `21` 与 `4` 的入站 `pcmanager:miLyraShareTransfer` 完整握手：

- **`21`（成功）**：
  1. 手机发 `category=5 services=["pcmanager:miLyraShareTransfer"] (trust=48)`
  2. 双方完成 `AccountPairHandshake`（`ServerNotify` → `ClientFinished` → `ServerFinished`）
  3. 手机紧接着发送加密 `ConnectionRequest`（381 B），随后经 Express TCP 成功传完图片；结束时发 `LOGI_CONN_DISCONNECT (reason = 52011)` 正常关闭。
- **`4`（失败）**：
  1. 手机同样发 `category=5 services=["pcmanager:miLyraShareTransfer"] (trust=48)`，同一物理链路上的 `com.milink.service:distributedHardware` 也能正常完成并收发数据；
  2. 双方同样成功完成 `AccountPairHandshake`（`ServerFinished` 171 B）；
  3. **手机未发送 `ConnectionRequest`，立刻回发 `LOGI_CONN_DISCONNECT (category = 4, reason = 36018)`**，并在界面显示「设备正忙 / 尝试结束互联任务后重试」。
  4. 即使在 `Hello` 中移除 `wifi_proto`（field 10）并在 `Hello` 与 `TrustedDeviceInfo` 中显式仅声明纯 LAN 介质（`MEDIUM_LAN | MEDIUM_LAN1 = 384`，不含 `MEDIUM_P2P = 32`），手机依然返回 `reason = 36018`。

对照开源实现 `ZeroFormStudio/HyperClix`（`crates/hyperclix-core/src/session/policy.rs`、`transport/nl80211.rs` 与 `docs/testing-poco-f8-ultra-global.md`）：

- `36018` 即 **`MISHARE_P2P_CONFLICT`**（缺少或冲突的 MiShare 传输链路）；
- HyperOS 端把 `TYPE_PC (4)` 视为原生小米笔记本（具备并发 Wi-Fi Direct P2P 能力），对入站 `pcmanager:miLyraShareTransfer` 走 P2P 链路校验；在没有并发 Wi-Fi Direct 能力时，`HyperClix` 同样会**强制限制账号身份只能选择 `OTHER_PC (21)`**。

### 1.3 顺带验证的局域网广播边界与「仅自己可见」隐私模式

同轮真机测试同时确认：如果**完全停用** `_lyra-mdns._udp` 响应器（仅靠 `00150323` 同账号 Mesh 在线），即便同账号手机也无法在「小米互传」分享面板中搜到电脑——纯局域网模式下，小米互传卡片发现仍依赖手机发起的 `_lyra-mdns._udp` QU 单播探测。

基于此结论，双端已改为**「允许所有人发现」（默认关闭 = 仅自己可见）**架构：
- **关闭（默认）**：`mc-discovery::Responder` 切至 `Visibility::SameAccountOnly`，**停止一切全网组播宣告**；仅被动监听同局域网中 `account_hash` 与本机一致的 mDNS 响应、已建立的同账号 Mesh 与通过校验的同账号 `Hello` 来学习自己手机的 IP，并**只向该白名单单播回复** mDNS 探测；同时 `receive_probe` 会在入口拒绝非同账号的主动 `Hello` 连接。
- **开启**：恢复完整局域网组播广播，同一局域网内所有小米手机均可在互传列表中看到并向本机发送文件。

而彻底脱离同局域网发现，仍需要下文的 **BLE 发现/控制 + Wi-Fi Direct P2P 升链**。

### 1.4 当前处理决策

- **暂时从设置页可选列表中移除 `小米笔记本 (4)`**，保留 6 种纯局域网双向实测可用的计算机类型：`Windows 笔记本 (21)`（Windows / Linux 默认）、`MacBook (14)`（macOS 默认）、`iMac (13)`、`Mac Studio (15)`、`Mac Mini (16)`、`Mac Pro (17)`。
- `mc-proto::discovery` 仍保留 `TYPE_PC = 4` 常量与 `is_computer_device_type(4)` 以正确解析局域网内真实小米笔记本的广播；本地配置若残留旧值 `4`，`normalize_lyra_device_type()` 会自动回落到平台默认值（Windows `21` / macOS `14`）。
- 未来在 Windows 端完成并发 Wi-Fi Direct P2P 后，再按硬件能力有条件重新开放 `TYPE_PC (4)`。

---

## 2. Wi-Fi Direct P2P 跨网直连可行性研究

### 2.1 目标场景

典型用户痛点：
- 电脑连接**公司有线网**、**企业 Wi-Fi** 或 **带 AP 隔离的校园网**；
- 手机使用 **4G/5G 蜂窝流量**（或与电脑不在同一网段）；
- 双方都希望**不中断各自原有网络连接**，直接建立高速无线直连，完成文件互传、剪贴板或投屏。

### 2.2 Lyra 协议层的完整 P2P 链路结构

脱离同一局域网后，整个连接分为三层（对照 Lyra 协议与 `HyperClix` 的 `lyra.proto` / `upgrade.rs`）：

```mermaid
flowchart LR
    A["1. BLE 带外发现与控制信道\n(FC66 广播 + GATT / L2CAP ATT)"] --> B["2. Lyra LinkUpgradeFrame 升链协商\n(ServerQuery / ServerAvailable / WifiGroupConfig)"]
    B --> C["3. Wi-Fi Direct P2P 无线直连\n(虚拟网卡 + 独立 P2P 子网 UDP/KCP + TCP)"]
    C --> D["4. 上层业务复用\n(MiShare / 剪贴板 / 妙享桌面)"]
```

1. **带外引导（无同局域网时的前提）**：
   - 当手机与电脑不在同一局域网时，mDNS 不可达，必须通过 **BLE** 建立初始控制链路：
     - 发现：`mc-ble` 已支持解析小米 `FC66` 蓝牙广播；
     - 建链：小米使用无配对弹窗的 BLE 信道（L2CAP ATT / GATT）承载初始 `PhysicalSync`、`AccountPairHandshake` 与 `LinkUpgradeFrame`。
2. **介质升链协议（`LinkUpgradeFrame`，走加密后的 Kind-17 逻辑通道）**：
   - 协商消息包含 4 类：`ServerAvailable (1)`、`ServerQuery (2)`、`ClientIntroduction (3)`、`ClientIntroductionAck (4)`；
   - `P2pRolePairs` 决定谁做 **GO（Group Owner，类似轻量热点）**、谁做 **GC（Group Client，加入方）**：
     - **`can_be_server = 1`（PC 做 GO，手机做 GC）**：PC 创建 Wi-Fi Direct 组，通过 `ServerAvailable` 下发 `WifiGroupConfig { ssid, password, channel, kcp: { ip, port }, server_mac }`，手机在不切流量主路由的前提下用次级 P2P 接口加入该组，并向 `kcp.ip:kcp.port` 发起连接与 `ClientIntroduction`；
     - **`can_be_client = 1, can_be_server = 0`（手机做 GO，PC 做 GC）**：PC 发 `ServerQuery`，手机起 GO 并回 `ServerAvailable`（含 `ssid`/`password`/`channel`/`kcp`），PC 用独立虚拟 Wi-Fi 接口以 GC 身份入组（这是 `HyperClix` 在 Linux 上通过 `hyperclix-p2pd` 实现的路线）。
3. **数据面迁移**：
   - 二级 P2P 物理链路完成 `ClientIntroduction` / `ClientIntroductionAck` 后，后续 `miLyraShareTransfer` / `cast` 通道自动迁移到 P2P 子网的 UDP/KCP + Express TCP，上层协议与现有 `mc-express`、`mc-mirror` 完全共用。

---

### 2.3 平台可行性评估

#### Windows：**可行，且可直接走原生 WinRT API（无需自定义驱动）**

Windows 是最适合落地 Wi-Fi Direct P2P 的平台，核心原因如下：

1. **原生 WinRT API 就绪（零虚拟网卡驱动折腾）**：
   - 官方小米电脑管家（`MiSmartShare`）在 Windows 上正是通过原生 WinRT **`Windows.Devices.WiFiDirect`** 实现（含 `WiFiDirectAdvertisementPublisher`、`WiFiDirectConnectionListener`、`WiFiDirectLegacySettings` 等），不需要像 `nekodrop` 那样折腾第三方网卡驱动或安装 NDIS 过滤驱动。
   - 本仓库 `apps/desktop-gpui` 已经锁定 `windows = "0.101"` crate，直接提供 `windows::Devices::WiFiDirect` 绑定，且运行在普通用户权限下（无需管理员提权）。
2. **Windows 必须优先采用「PC = Autonomous GO」路线**：
   - 通过 `WiFiDirectAdvertisementPublisher` + `Advertisement.IsAutonomousGroupOwnerEnabled = true` + `LegacySettings.IsEnabled = true`，Windows WDI 驱动栈会自动拉起系统内置的 **`Microsoft Wi-Fi Direct Virtual Adapter`**，生成 `DIRECT-...` SSID 与随机密码，并在虚拟网卡上分配独立子网 IP（常见为 `192.168.137.1` / `169.254.x.x`）。
   - **为什么不选 PC = GC**：在 Windows 上，普通用户态调用 `WiFiDirectDevice::FromIdAsync` 连接手机 GO 通常会弹出系统 WPS PIN / 确认框，而 `WlanConnect` 连接外部 SSID 会挤占并断开主机原有 Wi-Fi。反过来让 **Windows 做 GO、手机做 GC** 既不弹配对框，也不会断开 Windows 原有有线网或主 Wi-Fi。
3. **关于并发能力与 5 GHz 频段**：
   - **电脑连有线网**：Wi-Fi 网卡完全空闲，Wi-Fi Direct GO 可直接工作在 **5 GHz**，互传速度不受干扰。
   - **电脑已连 5 GHz Wi-Fi**：具体频段取决于网卡硬件与 WDI 驱动的并发能力（MCC 多信道并发或 SCC 同信道并发），并非必然降到 2.4 GHz；若硬件仅支持单频单信道，WDI 驱动会自动选择与主 Wi-Fi 同信道（SCC）或回落到 2.4 GHz，上层应用无需手工切驱动。
4. **已知约束与风险点**：
   - **与 Windows「移动热点」互斥**：系统开启「移动热点」时，`WiFiDirectLegacySettings` 会被系统抢占或报错中止，需要在 UI 中检测并提示关闭移动热点；
   - **纯台式机无 Wi-Fi 网卡**：需提前通过 `WiFiDirectAdvertisementPublisher` / `WlanApi` 检测无线适配器存在性，无网卡时优雅保持纯 LAN 模式（`OTHER_PC 21`）；
   - **真正的「免同局域网」还缺 BLE 控制信道**：仅实现 WinRT Wi-Fi Direct GO 只能在已有局域网控制面时把数据面升级到 P2P；要做到「电脑公司网 + 手机 5G 流量」零局域网发现，还需要补齐 Windows WinRT BLE（`Windows.Devices.Bluetooth.GenericAttributeProfile`）带外握手，并且需要实机验证 Windows BLE 栈能否在无系统配对弹窗下与小米手机建立 Lyra BLE 通道（部分 Windows 蓝牙驱动对未配对 L2CAP/GATT 的限制需实测）。

#### macOS：**系统级硬限制，原生 Wi-Fi Direct 不可行**

- Apple 从未向第三方应用开放标准 **WFA Wi-Fi Direct（P2P GO / 并发虚拟 Wi-Fi STA 接口）** 公开 API；
- `CoreWLAN` 只能控制主 Wi-Fi 接口（`en0`），如果去连手机的 `DIRECT-...` SSID，Mac 原有的 Wi-Fi 互联网连接会被立刻断开；
- Apple 自研的并发直连栈 **AWDL（`awdl0`，AirDrop 底层）** 既不对第三方开放控制，也与 Android/HyperOS 的标准 WFA Wi-Fi Direct 协议不兼容；
- 官方 macOS 版「小米互联服务.app」同样只走 `device_type = 14` 的纯局域网（或手机热点）路线，不支持标准 Wi-Fi Direct P2P。

**macOS 跨网替代思路（不改系统内核）**：
- 常规使用同局域网、手机个人热点或 USB 共享网络；
- 如需进一步研究「手机流量 + Mac 无同局域网」的一键体验，可单独评估小米手机广播中的 `com.xiaomi.bluetooth:LyraAccountApService`（通过 BLE 远程拉起手机热点并让 Mac 加入），但该方式仍会切换 Mac 的 Wi-Fi 连接，无法像 Windows Wi-Fi Direct 那样保留公司/校园 Wi-Fi。

#### Linux（参考）

- 可参考 `HyperClix` 的 `hyperclix-p2pd` 路线：用 `nl80211` 探测网卡是否支持并发 `managed` 接口，再通过受限系统服务 + `wpa_supplicant` 创建独立 `hcp2p0` 虚拟接口以 GC 模式入组，不中断宿主 Wi-Fi。

---

## 3. 分阶段实施路线图（Windows 优先）

按工程风险由低到高拆成 4 个阶段，核心协议全部落在共享 Rust crate，平台仅保留最小适配层：

| 阶段 | 范围 | 目标与验收标准 |
| --- | --- | --- |
| **Phase 0（已完成）** | `mc-proto::platform`、双端设置页 | Windows 默认 `21 (OTHER_PC)`、macOS 默认 `14 (MacBook)`，移除设置页中会触发 `36018` 的 `4 (TYPE_PC)`，确保纯局域网双向互传 100% 稳定。 |
| **Phase 1：Lyra 升链协议编解码** | `mc-proto`、`mc-daemon` | 新增 `LinkUpgradeFrame`（`ServerQuery`、`ServerAvailable`、`WifiGroupConfig`、`P2pRolePairs`、`ClientIntroduction`、`ClientIntroductionAck`）与 `WifiCapabilities` 编解码及单元测试。 |
| **Phase 2：Windows WinRT Wi-Fi Direct GO** | `apps/desktop-gpui`（平台适配）+ `mc-daemon`（状态机） | 接入 `windows::Devices::WiFiDirect`（`WiFiDirectAdvertisementPublisher` + `IsAutonomousGroupOwnerEnabled` + `LegacySettings` + `WiFiDirectConnectionListener`），在同局域网控制面下先跑通 `LinkUpgradeFrame` 升链至 P2P 子网传文件与回退 LAN；检测移动热点冲突与无无线网卡场景。 |
| **Phase 3：Windows BLE 跨网引导与 `TYPE_PC (4)` 回归** | `mc-ble`、`mc-transport`、`apps/desktop-gpui` | 评估并实现 Windows BLE 带外控制信道（验证免配对弹窗通信），实现「电脑有线/公司网 + 手机流量」免同局域网互联；在具备并发 Wi-Fi Direct 能力的 Windows 机器上重新开放 `TYPE_PC (4)`（小米笔记本）。 |
