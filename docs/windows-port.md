# Windows 迁移可行性报告（feat/windows-port 分支）

> 状态：协议栈本体与 GPUI 桌面壳均已在 Windows 本机完成编译、单元测试、本地 socket
> 集成测试与壳交互验证；与真实 Xiaomi 手机的现场互操作验收**尚未完成**（见文末验收层级声明）。

## 一、结论

**可行，且成本远低于预期。** 全部 12 个 crate 的协议层（wire 编解码、mDNS、
KCP 传输、加密、Express 文件面、镜像控制码流）本来就是纯 Rust、零 macOS 依赖，
Windows 上直接可编译。macOS 绑定集中在 4 个边缘模块，均已在本分支完成移植或隔离：

| 模块 | macOS 实现 | Windows 处理 | 迁移成本 |
| --- | --- | --- | --- |
| 控制通道（mc-daemon/control） | Unix socket | TCP + 端点文件 + 令牌认证 | 中 |
| 剪贴板（mc-clipboard） | pbpaste/pbcopy + JXA | clipboard-win 安全封装 + 剪贴板历史敏感格式检测 | 中 |
| 自启服务（service.rs + install） | launchd agent | HKCU Run 键（reg.exe） | 小 |
| mDNS socket | SO_REUSEPORT | cfg 门控；SO_REUSEADDR 已可共享 5353 | 极小 |
| BLE 扫描（mc-ble） | 实为占位常量，扫描在 Swift 壳 | 暂不阻塞；后续可用 WinRT BLE API | 未做 |
| 投屏壳（macos/MiConnectLite + mc-ffi） | Swift AppKit/AVFoundation | 未移植（后续经 GPUI 窗口 + WebCodecs 渲染） | 大 |

## 二、Windows 验证结果（本分支实测）

- `cargo check --workspace --all-targets`：通过。
- `cargo test --locked --workspace`：25 个测试目标全部通过，含
  - mc-daemon 33 项（含 `full_loopback_native_file_receive_from_simulated_phone`
    真实 127.0.0.1 socket 端到端收文件）；
    - mc-clipboard 11 项（含 Windows 真实剪贴板读写往返）；
  - mc-control 6 项（含 TCP 端点文件 + 令牌往返）。
- `cargo clippy --locked --workspace --all-targets -- -D warnings`：通过。
- `cargo fmt --all --check`：通过。
- `cargo build --release --locked -p mc-daemon`：mcl.exe 5.3 MB。
- 冒烟：`mcl status` 正确报告注册表自启状态与 %LOCALAPPDATA% 日志路径。

## 三、改动概览

2. `mc-daemon` 控制通道跨平台 + SO_REUSEPORT 门控。
3. 基础路径与自启：home 兼容 USERPROFILE，配置/日志落 %APPDATA%/%LOCALAPPDATA%，
   install/uninstall/status 走 Run 键，信号注册容错（Windows 无 SIGTERM 语义）。
4. 剪贴板 Windows 后端 + SystemPasteboard 平台别名。
5. fmt/clippy 门禁收敛。
6. 桌面壳 + 本报告（壳方案经 Tauri 2 → WinUI 3 → GPUI 三轮迭代，最终落地纯 Rust GPUI，见 `apps/desktop-gpui`）。

## 四、运行时注意事项（Windows 特有）

- **防火墙**：入站 UDP 5353（mDNS）与动态端口（KCP/Express/控制通道均在 127.0.0.1
  或局域网口）需放行；首次运行会触发 Windows 防火墙弹窗。
- **剪贴板并发**：Win32 剪贴板是全局独占资源，单线程串行访问（测试已按此约束串行）。
- **剪贴板敏感判定**：检测 ExcludeClipboardContentFromMonitorProcessing 与
  CanIncludeInClipboardHistory / CanUploadToCloudClipboard 三个注册格式的零值 DWORD，
  与 1Password/Bitwarden 的 Windows 行为对齐。
- **自启语义降级**：Run 键只做登录启动，无 launchd KeepAlive 等价物；需要守护时
  用 GPUI 托盘壳常驻或计划任务。
- **CLI 输出编码**：中文路径/输出在旧控制台需 chcp 65001；Windows Terminal 无碍。

## 五、桌面壳最终方案（GPUI 纯 Rust）

> **方案迭代记录**：曾先后评估过 Tauri 2（web 壳，被否决）、WinUI 3（C# 双语言成本）与
> GPUI，最终选择 **GPUI 纯 Rust 路线**——仓库保持单语言，托盘/面板/登录闭环已在
> `apps/desktop-gpui` 落地，早期骨架均已删除。

## 五、桌面壳能力（apps/desktop-gpui）

**形态**：托盘常驻的悬浮面板（PopUp 工具窗口，不进任务栏），380×560 DIP 设计尺寸，
按系统 DPI 缩放；浅/深色主题跟随系统即时切换。

- **托盘**：Win32 NotifyIcon（左键切换面板、右键菜单显示/退出、关窗收起到托盘）；
  启动时窗口隐藏，呼出前先按工作区右下角定位再显示，无跳变闪烁
- **标题栏**：自绘 Win11 风格（绿点状态 + 标题 + UDP 端口 + 关闭按钮），拖拽/关闭走
  `window_control_area` 原生命中；关闭按钮 hover 红底白叉（状态驱动，非样式级联）
- **组件库** `src/ui.rs`：统一色板（浅/深）、标题栏、开关行（滑块缓动动画）、
  主/次按钮、编号步骤列表；面板与登录页共用同一套组件
- **动效**：面板呼出淡入上浮、二维码淡入、等待提示脉冲、开关滑块滑动
- **进程内接收服务**：`receive_probe` 后台线程驱动，UDP 广播 + 自动收文件 + 剪贴板通道，零子进程
- **进程内扫码登录**：Passport QR 会话真实网络拉取 → 二维码本地栅格化 → 手机确认后
  自动签发 Cert2/Cert3 存入 identity.json → 服务自动以签发 did + 同账号身份重启广播；
  登录页含分步操作引导（设置→小米账号 / 扫一扫 / 扫描 / 确认）
- **稳定性**：登录代际标记（取消/重试后旧轮询不抢占界面）、服务重启有界等待线程退出、
  渲染期设计尺寸守卫（Aero Snap 拉伸后自动复位）、单实例互斥锁（SetLastError 归零后判定）
- **构建**：`apps/desktop-gpui/build.ps1`（MSVC 环境初始化、产物固定到 ASCII 路径
  `C:\mcl-target`、按 profile 切换 aws-lc-sys 汇编、构建前自动停旧实例）
- **门禁**：仓库根 `gate.ps1` 一键跑主工作区 + 壳的 fmt/clippy/test

## 六、验收层级声明（诚实边界）

- ✅ 已做：Windows 本机单元测试、真实本地 socket 双端集成测试、release 构建与 CLI 冒烟、
  GPUI 壳的托盘/面板/主题/DPI/扫码渲染在本机截图验证。
- ⚠️ 部分：扫码登录的**网络链路**已用真实 Passport 会话验证（会话创建、二维码载荷、
  长轮询端点），但**手机端确认到证书签发**的完整闭环尚未在 PR 提交前完成真机验收。
- ❌ 未做：与真实 Xiaomi 手机在同一局域网的发现/互传/剪贴板/投屏现场验收。
  （需真机操作验证后，本报告的互操作结论才可升级为「真机通过」。）