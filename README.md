# mi-connect-lite

> 非官方项目，与小米公司无隶属、合作、授权或背书关系。相关产品名称与商标归各自权利人所有。

用 **Rust + SwiftUI** 实现的 HyperConnect / Lyra 跨平台互操作核心与 macOS 客户端。**无需 Electron、不依赖官方「小米互联服务.app」，手机端也不用安装第三方伴侣 App**，直接与 HyperOS 的「小米互传」「妙享桌面」、跨设备剪贴板和通知能力互通。

![MiConnectLite 界面展示](pic/展示.jpg)

## 功能

**互传与账号**
- mDNS 自动发现与 BLE 辅助扫描；支持历史设备回退、手动地址和设备固定。
- 小米账号扫码登录、云端设备证书与同账号免确认互认；也可关闭账号模式，改由手机确认接收。
- 双向文件互传：手机 → Mac 自动接收；Mac → 手机主动发送，支持多文件、文件夹、自定义接收目录和传输历史。
- 支持面板拖拽发送和***屏幕顶部全局拖拽发送框***。

**剪贴板与通知**
- 跨设备剪贴板实时双向同步（当前为短文本，≤ 3072 字节）：自动重连、敏感内容过滤、防回环与同步日志。
- 手机锁屏通知同步，可***自定义订阅***应用名单；***短信验证码自动复制到 Mac 剪贴板***。
- 点击通知可直接打开对应应用的独立窗口。

**妙享桌面（投屏）**
- 主屏投屏与***独立应用窗口***；支持最近应用列表、应用接力、窗口置顶和投屏音量调节。
- 鼠标 / 滚轮、***触控板多指手势***、键盘操作和底部导航键。
- 独立应用窗口支持拖边缩放与***平板模式显示***。

<details>
<summary>独立窗口平板模式</summary>

![MiConnectLite 独立窗口平板模式](pic/独立窗口平板模式.jpeg)

</details>

- ***跨端文件拖拽***：文件、图片可直接拖入主屏或独立窗口投放。
- 支持 `MiTrustService` 跨端 Touch ID 解锁。

**手机相机**
- 前置 / 后置镜头实时预览、切换、镜像、旋转与 16:9 / 9:16 裁切。
- ***OBS 虚拟摄像头直推***，或提供本地 HTTP MPEG-TS 流供 OBS 等软件拉取。
- 
<details>
<summary>手机相机推流obs</summary>

![MiConnectLite 手机相机推流obs](pic/手机相机推流obs.jpeg)

</details>

**系统集成**
- 原生菜单栏应用、Dock 图标与窗口管理、登录时启动、更新检查、运行日志、本机广播名称与后台服务启停。
- 提供纯 Rust 命令行 `mcl`，覆盖登录、证书、互传、剪贴板与投屏探测等能力。

**低资源占用（macOS）**
- 全原生 Rust + SwiftUI，不使用 Electron；空闲时后台单进程常驻。
- App 体积与内存占用对比（Apple Silicon、本机实测）：

| 指标 | MiConnectLite.app | 小米互联服务.app（官方） |
| --- | ---: | ---: |
| App 体积 | **12.4 MB** | 617.2 MB |
| 空闲常驻内存 | **约 22 MB** | 约 600 MB |

> 体积按 `du -sk` 统计；MiConnectLite 的空闲内存指未打开投屏时 `top` / `vmmap --summary` 的物理内存占用，随窗口与投屏会话变化。官方内存为 Electron 多进程架构的典型量级，不是同条件采样。

**Windows 11 托盘面板（Rust + GPUI）**

| 互传 | 设置 |
| --- | --- |
| <img src="pic/windows-share.png" alt="Windows 面板：互传页" width="280"> | <img src="pic/windows-settings.png" alt="Windows 面板：设置页" width="280"> |
| **剪贴板** | **账号** |
| <img src="pic/windows-clipboard.png" alt="Windows 面板：剪贴板页" width="280"> | <img src="pic/windows-account.png" alt="Windows 面板：账号页" width="280"> |

> 同一套 Rust 协议栈驱动的 Windows 托盘面板（`apps/desktop-gpui`，GPUI 纯 Rust 壳，Win11 Fluent 风格，浅/深主题）：进程内驱动 mDNS + WinRT BLE 发现、历史设备缓存与并发单播回退、设备 Pin 与手动地址直连、文件与文件夹递归互传（含托盘快传小窗与资源管理器精确定位）、跨设备剪贴板（退避重试/手动控制/投屏互斥）、扫码登录与设备证书签发、手机锁屏通知同步（Windows 通知权限检测 + 点击直达应用 + 短信验证码自动复制）、妙享桌面（Media Foundation H.264/HEVC MFT 及缺失 HEVC 扩展自动检测与商店一键跳转、音频、键鼠/IME/粘贴/导航/置顶/捏合手势、独立应用窗口与四档密度、应用接力、跨端拖拽、Windows Hello 解锁）、手机相机实时预览与本地 HTTP MPEG-TS 流、界面内编辑广播名、周期更新检查与 2 MiB 轮转落盘日志；无 WebView、无 XAML，Win32 托盘常驻。详见 [docs/windows-port.md](docs/windows-port.md)。

## 平台

| 平台 | 状态 |
| --- | --- |
| macOS 14+（Apple Silicon / Intel） | 完整客户端，主要功能已实现并有部分真机验证 |
| Windows 11（`apps/desktop-gpui`，GPUI） | 🧪 核心功能已全面对齐 macOS（互传/文件夹/BLE与缓存发现/剪贴板重连互斥/锁屏通知点击直达/妙享桌面含 HEVC、音频、独立应用、接力、拖拽、Windows Hello/手机相机与本地流/可编辑名称与轮转日志），通过 Windows 本机单元测试、真实本地 socket 集成测试与 61 项壳测试；**尚未与真实 Xiaomi 手机做现场验收**（扫码登录仅验证网络链路）。完整对照、剩余平台差异与验收边界见 [Windows 端口文档](docs/windows-port.md) |
| 命令行 `mcl` | 与 macOS 客户端共用 Rust 核心 |

完整功能、验证状态与限制见 [macOS 功能清单](docs/macos-features.md)。

## 构建

需要 macOS 14+ 与最新稳定版 Rust。在 Apple Silicon 上发布构建使用 macOS 27 / Xcode 27，Intel 使用 macOS 26 / Xcode 26。

```sh
./scripts/build-macos-app.sh
open target/macos/MiConnectLite.app
```

首次启动请允许「本地网络」与「蓝牙」权限；接管三指手势还需辅助功能 / 输入监控权限。构建参数、CLI 用法和排错说明见 [AGENTS.md](AGENTS.md)。

Windows 11 桌面壳由 GitHub Actions 的 `Release MiConnectLite` 工作流构建：`build-windows`
job 产出 `MiConnectLite-<version>-windows-x86_64.zip` 与对应的 `.sha256`，打 `v*` tag 时
和 macOS 产物一起发布。本地构建说明见 [apps/desktop-gpui/README.md](apps/desktop-gpui/README.md)。

## 文档

- [macOS 功能清单](docs/macos-features.md) — 全部功能、验证状态与已知限制
- [Windows 端口：协议移植与 GPUI 托盘面板](docs/windows-port.md) — Windows 端构建、当前进度与验收层级
- [跨平台职责与迁移](docs/cross-platform.md)
- [小米互传设备卡片：名称、图标与设备类型](docs/mishare-device-identity.md)
- [开发者 / Agent 指南](AGENTS.md)

## 已知限制

- 剪贴板同步目前只支持短文本；超长文本与图片的按需拉取尚未完善。
- 使用 `MiConnectLite.app` 或 `mcl native-*` 前，请退出官方「小米互联服务.app」，避免竞争 mDNS 身份与端口。
- Windows 客户端已完成与 macOS 主要功能的协议与界面壳对齐并通过 61 项本机单元/无头测试，但**尚未完成真实 Xiaomi 手机现场验收**；系统级平台差异（如 OBS 本地流替代 CoreMediaIO 直推、HEVC 投屏/相机需安装 Windows OEM HEVC 视频扩展并在启动时自动检测与一键跳转商店等）见 [Windows 端口文档](docs/windows-port.md) 第七、八节。

## License

[MIT](LICENSE)

---

## 免责声明与法律声明 / Disclaimer & Legal Notice

> [!IMPORTANT]
> 本项目基于 [MIT License](LICENSE) 开源。下载、构建、分发或使用本项目的源码及二进制产物，即表示您已阅读、理解并同意以下合规说明与免责条款。

### 1. 无官方关联与商标声明（Non-Affiliation & Trademarks）

- **mi-connect-lite / MiConnectLite** 为完全独立的第三方开源软件项目，与小米科技有限责任公司（Xiaomi Inc.）及其任何关联公司均无隶属、合作、授权、赞助或背书关系。
- 本仓库文档、界面或代码中提及的 “Xiaomi”、“小米”、“HyperOS / 澎湃互联”、“MIUI”、“小米互传”、“MiShare”、“妙享桌面”、“Lyra” 等产品名称与注册商标均为其各自权利人的合法财产，此处仅作**互操作兼容性说明**之用。
- 本仓库**不包含**任何厂商专有二进制文件、闭源动态库、官方应用资源、官方私钥或受版权保护的原始代码；全部实现均为面向跨平台协议互操作的独立原创 Rust / Swift 代码。

### 2. 使用目的与合规义务（Lawful & Personal Interoperability Use）

- 本项目旨在探索 macOS（及后续跨平台适配）与移动设备间的原生协议互操作技术，仅限用户在自己合法拥有或已获得明确授权的个人设备之间使用。
- 严禁将本项目用于未经授权访问他人设备、绕过设备安全限制、商业化冒充官方客户端、恶意自动化滥用，或任何违反您所在国家/地区法律法规及设备厂商服务条款的用途。

### 3. 账号认证与数据隐私（Account & Privacy Notice）

- **mi-connect-lite / MiConnectLite** 不设任何第三方云端中转服务器。扫码登录由用户主动发起并直接与官方 Passport / 云端接口通信，生成的本地密钥、证书与凭据仅以受限权限（`0600`）存储于本机 `~/.config/mcl/` 目录；局域网传输（mDNS、UDP/KCP、TCP）及 BLE 辅助发现均在本地设备间直连完成。
- 使用第三方客户端登录账号或调用相关接口可能触发官方风控或违反部分服务条款，由此产生的一切账号限制、认证失效或兼容性问题由用户自行评估并承担责任。

### 4. 无担保与免责条款（No Warranty / Limitation of Liability）

- 本软件按“现状”（AS-IS）提供，不附带任何明示或默示的担保，包括但不限于适销性、特定用途适用性、持续可用性及不侵权担保。上游系统更新或协议变更可能导致部分或全部功能随时失效。
- 在适用法律允许的最大范围内，项目作者及贡献者不对因使用或无法使用本软件而产生的任何直接、间接、偶然、特殊或后果性损害（包括但不限于数据丢失、系统异常、网络中断或账号问题）承担任何责任。

### 5. 权利人通知（Takedown / Rights-Holder Contact）

- 如任何商标、著作权或相关权利人认为本仓库中的任何内容侵犯了您的合法权益，请通过 GitHub Issue 或仓库维护者公开联系方式与我们联系，我们将在核实后及时处理并移除相关内容。
