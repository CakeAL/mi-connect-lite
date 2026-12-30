# mi-connect-lite

**简体中文** · [English](README.en.md) · [下载](#下载) · [平台与构建](#平台与构建) · [文档](#文档)

> **Windows + HyperOS 2**　[兼容版中文指南](hyperos2-compat/README.md) · [English guide](hyperos2-compat/README.en.md) · [MacBook 兼容互传](hyperos2-compat/README.md#macbook-兼容互传)
>
> 若手机的「小米互传」里找不到 Windows 电脑，请先查看兼容模式的使用条件。兼容版在 `hyperos2-compat/` 下独立构建，支持文件互传、剪贴板、投屏、独立应用和接力。

> 非官方项目，与小米公司无隶属、合作、授权或背书关系。相关产品名称与商标归各自权利人所有。

mi-connect-lite 用 **Rust** 实现 HyperConnect / Lyra 互操作，让 macOS 和 Windows 电脑与 HyperOS 手机互传文件、共享剪贴板、同步通知，并通过「妙享桌面」操作手机。手机无需安装伴侣 App，电脑无需运行 Electron 或官方「小米互联服务.app」。

[Windows 使用指南](docs/windows-port.md) · [macOS 功能清单](docs/macos-features.md) · [更新日志](CHANGELOG.md)

![MiConnectLite 界面展示](pic/展示.jpg)

## 功能

**互传与账号**
- mDNS 自动发现与 BLE 辅助扫描；支持历史设备回退、手动地址、设备固定、虚拟网卡过滤与换 IP 缓存刷新。
- **隐私模式（仅自己可见）**：「设置 → 设备与隐私 → 允许所有人发现」默认关闭，仅单播回复同账号手机并拦截陌生设备连接；需要面向局域网内其他小米设备时可随时开启。
- 小米账号扫码登录、云端设备证书与同账号免确认互认；也可关闭账号模式，改由手机确认接收。
- 支持在设置页切换 6 种纯局域网可用的计算机设备类型（Windows 默认 `21` Windows 笔记本，macOS 默认 `14` MacBook），并区分「电脑」徽章、优先选中手机；**两台电脑之间也可通过该协议互传文件**。
- 双向文件互传：手机 → 电脑自动接收（可选开启接收前审批，由电脑端同意/拒绝）；电脑 → 手机主动发送，支持多文件、文件夹、运行中热更新接收目录和传输历史。
- **方案 C 快传接收框**：可将文件拖入面板发送；macOS 顶部悬浮框与 Windows 右下角置顶快传小窗均支持多设备拖入自动切换（1–3 台并排卡片直投，4 台及以上顶部胶囊栏 + 统一拖放区）。

![两台电脑之间通过 MiConnectLite 快传互传](pic/pc-to-pc-transfer.jpg)

**剪贴板与通知**
- 跨设备剪贴板实时双向同步（当前为短文本，≤ 3072 字节）：自动重连、敏感内容过滤、防回环与同步日志。
- **跨平台自绘通知中心**：支持在「自绘通知 / 系统通知 / 关闭」三种模式间切换；提供 1.5s 滑动窗口平滑的实时传输速率与进度条、多文件合并为单条通知并点击定位选中文件、通知历史栏目与分类筛选、分类弹窗/声音开关、系统提示音预设（macOS 默认 Bubble）、自定义停留时长、剪贴板/连接提醒及传输审批卡片。
- 可自定义手机锁屏通知的应用订阅名单，短信验证码可自动复制到电脑剪贴板；点击通知可直接打开对应应用的独立窗口。

**妙享桌面（投屏）**
- 可以投放整个手机屏幕，也可以在独立窗口打开最近使用的应用。支持应用接力、窗口置顶和投屏音量调节。
- 支持鼠标点击、右键返回、滚轮、触控板手势、键盘输入和底部导航。独立应用窗口支持拖边缩放与平板模式显示。
- 可以把文件和图片拖入投屏或独立应用窗口。手机锁定时，macOS 支持触控 ID 解锁，Windows 支持 Windows Hello 解锁。
- Windows 主投屏窗口的导航键在底部，音量和置顶在右侧。详见[投屏操作指南](docs/windows-port.md#投屏操作)。

<details>
<summary>独立窗口平板模式</summary>

![MiConnectLite 独立窗口平板模式](pic/独立窗口平板模式.jpeg)

</details>

**手机相机**
- 前置 / 后置镜头实时预览、切换、镜像、旋转与 16:9 / 9:16 裁切。
- macOS 支持直推 OBS Virtual Camera，两端均提供本地 HTTP MPEG-TS 流供 OBS 等软件拉取。

<details>
<summary>手机相机推流到 OBS</summary>

![MiConnectLite 手机相机推流到 OBS](pic/手机相机推流obs.jpeg)

</details>

**系统集成**
- macOS：原生菜单栏应用、Dock 图标与窗口管理、登录时启动，macOS 26 及以上提供 Liquid Glass 外观。
- Windows：Win32 托盘常驻、Rust + GPUI 的 Win11 Fluent 风格面板（浅 / 深主题、DPI 自适应）、登录时启动、WinRT Toast 与通知权限检测、托盘快传小窗、HEVC 解码器检测与 Microsoft Store 跳转。
- 两端均支持 GitHub Release 更新检查、运行日志、本机广播名称与后台服务启停。
- 提供纯 Rust 命令行 `mcl`，覆盖登录、证书、互传、剪贴板与投屏探测等能力。

**低资源占用**
- 两端都是原生实现，不运行 Electron：macOS 客户端使用 Rust + SwiftUI，Windows 客户端使用 Rust + GPUI（无 WebView、无 XAML）。

| 指标 | MiConnectLite（Windows 版） | MiConnectLite（macOS 版） | 小米互联服务.app（官方） |
| --- | ---: | ---: |
| 应用体积 | 约 23 MB（x86_64 Release） | 12.4 MB（Apple Silicon） | 617.2 MB |
| 常驻内存（未打开投屏） | 约 30 MB（进程工作集） | 约 22 MB |  约 600 MB |

> macOS 版对比官方「小米互联服务.app」（Apple Silicon 早期采样）：体积 **12.4 MB** 对 617.2 MB，空闲常驻内存 **约 22 MB** 对约 600 MB（v0.3.0 改为共享 `libmc_ffi.dylib` 后体积进一步精简，详见 [性能与共用重构现状](docs/refactoring-plan.md)）。体积按 `du -sk` 统计；MiConnectLite 的空闲内存指未打开投屏时 `top` / `vmmap --summary` 的物理内存占用。Windows 数据来自本机 x86_64 Release 构建；内存为未打开投屏时进程工作集（`WorkingSet64`），包含共享页面，会随连接、面板与投屏会话变化。官方内存为 Electron 多进程架构的典型量级，不是同条件采样。

<details>
<summary>Windows 11 界面截图（演示数据）</summary>

| 互传 | 设置 |
| --- | --- |
| <img src="pic/windows-share.png" alt="Windows 面板：互传页" width="280"> | <img src="pic/windows-settings.png" alt="Windows 面板：设置页" width="280"> |
| **剪贴板** | **账号** |
| <img src="pic/windows-clipboard.png" alt="Windows 面板：剪贴板页" width="280"> | <img src="pic/windows-account.png" alt="Windows 面板：账号页" width="280"> |

</details>

## 下载

**[下载最新稳定版（v0.3.1）](https://github.com/CakeAL/mi-connect-lite/releases/latest)**

发布说明与版本差异见 [v0.3.1 更新日志](CHANGELOG.md#031---2026-12-29)。如需提前体验 `main` 分支最新改动，可按下方步骤构建。

| 系统 | 架构 | Release 资产 |
| --- | --- | --- |
| macOS 14+ | Apple Silicon（arm64） | `MiConnectLite-<version>-macos-arm64.zip` |
| macOS 14+ | Intel（x86_64） | `MiConnectLite-<version>-macos-x86_64.zip` |
| Windows 11 | x86_64 | `MiConnectLite-<version>-windows-x86_64.zip` |
| Windows 11 | ARM64（arm64，实验构建） | `MiConnectLite-<version>-windows-arm64.zip` |
| [HyperOS 2 兼容版](hyperos2-compat/README.md) | Windows 11 x64 | `MiConnectLite-hyperOS2_Windows.exe`（仅限包含该附件的版本） |

macOS 的 Apple Silicon 与 Intel 是两份独立构建，请按芯片选择。Release 同时提供 `SHA256SUMS.txt`，用于校验发布文件。若没有兼容版附件，可按[独立构建步骤](hyperos2-compat/README.md#从源码构建)生成 EXE。

## 平台与构建

| 平台 | 客户端 | 要求 |
| --- | --- | --- |
| macOS 14+（Apple Silicon / Intel） | Rust + SwiftUI 原生菜单栏应用 | Liquid Glass 需 macOS 26+；Apple Silicon 发布构建使用 macOS 27 / Xcode 27，Intel 使用 macOS 26 / Xcode 26 |
| Windows 11（x86_64 / ARM64） | Rust + GPUI 原生托盘应用，位于 `apps/desktop-gpui` | 最新 stable Rust（MSVC 工具链）、CMake；x86_64 Release 另需 NASM，ARM64 构建另需 Clang/LLVM（`clang` / `clang-cl`） |
| 命令行 `mcl` | 与两个客户端共用 Rust 核心 | 最新 stable Rust，支持 `--locked` 构建 |

**macOS**

```sh
./scripts/build-macos-app.sh
open target/macos/MiConnectLite.app
```

首次启动请允许「本地网络」与「蓝牙」权限；接管三指手势还需辅助功能 / 输入监控权限。`--arch arm64|x86_64` 可指定架构，参数与交叉构建说明见 [AGENTS.md](AGENTS.md)。

**Windows 11**

安装 Visual Studio Build Tools 的「使用 C++ 的桌面开发」工作负载即可，无需安装完整 IDE。确认 CMake 和 NASM 可用，在仓库根目录运行以下命令。如果正在运行构建目录中的目标程序，请先完成文件传输并从托盘退出。

```powershell
powershell -ExecutionPolicy Bypass -File apps\desktop-gpui\build.ps1 -Release
```

运行 `C:\mcl-target\release\MiConnectLite.exe`，点击任务栏通知区域的图标打开面板。首次连接见 [Windows 使用指南](docs/windows-port.md#首次使用)，调试和无头测试见 [Windows 开发说明](apps/desktop-gpui/README.md)。

**验证与发布**

- [Windows 本地检查](apps/desktop-gpui/README.md#测试与门禁)覆盖 Rust 主工作区和 GPUI 客户端。另行运行[结构检查脚本](scripts/check-structure.sh)核对 Clippy 豁免数量和两份 FFI 头文件。Swift 测试需要在 Mac 上运行。
- [Release 工作流](.github/workflows/release.yml)在推送 `v*` 标签时构建并发布四个平台/架构的压缩包（macOS arm64 / x86_64、Windows x86_64 / ARM64 实验构建），发布说明来自 [CHANGELOG.md](CHANGELOG.md)。手动触发只上传工作流产物。完整测试在本地执行。

## 文档

- [更新日志（CHANGELOG）](CHANGELOG.md) — 每个版本的发布说明与下载链接
- [macOS 功能清单](docs/macos-features.md) — 功能、交互入口、底层模块与验证状态
- [Windows 客户端](docs/windows-port.md) — 首次使用、投屏操作、平台差异与排错
- [Windows 壳 README](apps/desktop-gpui/README.md) — 架构、构建、测试与截图
- [跨平台职责](docs/cross-platform.md) — Rust 核心与双端平台适配边界
- [性能与共用重构现状](docs/refactoring-plan.md) — 已落地优化与后续计划
- [小米互传设备卡片：名称、图标与设备类型](docs/mishare-device-identity.md)
- [Wi-Fi Direct P2P 跨网直连研究](docs/wifi-direct-p2p.md)
- [开发者 / Agent 指南](AGENTS.md)

## 已知限制

- 剪贴板同步目前只支持短文本（≤ 3072 字节）；超长文本与图片的按需拉取尚未完善。非投屏独立剪贴板同步在部分 HyperOS 3 机型（如小米 13）上待新版复测确认。
- Windows ARM64 构建（`MiConnectLite-<version>-windows-arm64.zip`）为实验性产物，仅确认编译打包通过，尚未在真实 ARM64 设备上完成端到端验收。
- 使用 `MiConnectLite.app` 或 `mcl native-*` 前，请退出官方「小米互联服务.app」，避免竞争 mDNS 身份与端口。
- Windows 的 HEVC 投屏与手机相机依赖系统已安装的 Media Foundation HEVC 解码器（OEM HEVC 视频扩展或显卡 MFT）；缺少 HEVC 组件时，应用会在启动媒体功能时提示并可一键跳转 Microsoft Store。
- Windows 的 OBS 桥接只提供本地 HTTP MPEG-TS 拉流，不像 macOS 支持 OBS Virtual Camera 直推；Windows 无法在无驱动的情况下全局接管系统三指手势，且从浏览器或第三方文件管理器拖起文件不会自动弹出托盘快传小窗。完整差异见 [Windows 客户端](docs/windows-port.md)。

## License

[MIT](LICENSE)

---

<a name="legal-notice"></a>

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

- **mi-connect-lite / MiConnectLite** 不设任何第三方云端中转服务器。扫码登录由用户主动发起并直接与官方 Passport / 云端接口通信，生成的本地密钥、证书与凭据存储在每用户配置目录的 `mcl` 下（Windows 为 `%APPDATA%\mcl\`，macOS / Unix 为 `~/.config/mcl/`，Unix 权限为 `0600`）；局域网传输（mDNS、UDP/KCP、TCP）及 BLE 辅助发现均在本地设备间直连完成。
- 使用第三方客户端登录账号或调用相关接口可能触发官方风控或违反部分服务条款，由此产生的一切账号限制、认证失效或兼容性问题由用户自行评估并承担责任。

### 4. 无担保与免责条款（No Warranty / Limitation of Liability）

- 本软件按“现状”（AS-IS）提供，不附带任何明示或默示的担保，包括但不限于适销性、特定用途适用性、持续可用性及不侵权担保。上游系统更新或协议变更可能导致部分或全部功能随时失效。
- 在适用法律允许的最大范围内，项目作者及贡献者不对因使用或无法使用本软件而产生的任何直接、间接、偶然、特殊或后果性损害（包括但不限于数据丢失、系统异常、网络中断或账号问题）承担任何责任。

### 5. 权利人通知（Takedown / Rights-Holder Contact）

- 如任何商标、著作权或相关权利人认为本仓库中的任何内容侵犯了您的合法权益，请通过 GitHub Issue 或仓库维护者公开联系方式与我们联系，我们将在核实后及时处理并移除相关内容。
