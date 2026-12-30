# MiConnectLite — HyperOS 2 Compatibility Edition · Windows 开发说明

Windows 11 客户端使用 Rust 和 gpui-fast 0.1.25，在同一进程内调用共享协议栈。界面由 GPUI 绘制，无需 WebView2 或 XAML。首次使用、文件发送、投屏和排错见 [Windows 使用指南](../../docs/windows-port.md)。

## 与 macOS 版的对应关系

| macOS（SwiftUI + `mc-ffi`） | Windows（GPUI 壳） |
| --- | --- |
| 菜单栏图标、弹出面板、Dock 窗口管理 | Win32 托盘图标、右下角悬浮面板、独立投屏/相机窗口 |
| `NSPasteboard` 剪贴板与系统通知 | `clipboard-win` 剪贴板后端与 WinRT Toast |
| VideoToolbox / Core Audio | Media Foundation 解码；主投屏经 D3D11 VideoProcessor 输出至 DirectComposition 合成层，音频经 `waveOut` 播放 |
| CoreBluetooth | WinRT `BluetoothLEAdvertisementWatcher` 解析 `FC66` 广播；解析规则来自共享 `mc-ble` |
| launchd 自启 | 设置页写 `HKCU\...\Run\MiConnectLiteWindows`（与 `mcl install` 同一值） |
| Touch ID 跨端解锁 / OBS 直推 | Windows Hello（CNG RSA-2048 + `UserConsentVerifier`）/ 本地 HTTP MPEG-TS 流 |

## 代码入口

- `src/main.rs`：单实例互斥、`AppUserModelID`、托盘常驻；隐藏的 `RootView` 面板与快传小窗在这里创建。支持 `--screenshot <dir>` 离屏截图模式。
- `src/app.rs`：`RootView` 状态、分页（互传 / 剪贴板 / 账号 / 设置）、服务事件轮询、通知/验证码展示与空闲工作集回收。
- `src/service.rs`、`src/login.rs`：后台接收/发现线程与进程内 Passport 扫码登录。
- [投屏窗口](src/mirror/view.rs)管理会话、重连、输入和视频布局。[投屏控件](src/mirror/view/chrome.rs)绘制导航、工具栏、音量条和悬浮提示。[原生合成层](src/mirror/overlay.rs)负责 D3D11 视频与 GPUI 浮层的可见区域。
- [独立应用选择器](src/mirror/picker.rs)和[手机相机](src/camera/view.rs)使用各自的窗口。主投屏窗口的布局和音量由 [`MirrorLayout`](src/settings.rs) 保存。
- `src/tray.rs`、`src/drop_shelf.rs`、`src/custom_notify.rs`、`src/ui.rs`、`src/input.rs`：Win32 托盘、方案 C 快传小窗、透明置顶自绘通知中心（含实时速度进度条与传输审批）、WinUI 3 / Fluent 2 自绘组件与 IME 文本输入。
- [锁屏应用启动提示](src/mirror/launch_prompt.rs)负责手机锁屏打开独立应用时的主屏幕醒目提示浮层；`src/trust.rs` 通过 `IUserConsentVerifierInterop::RequestVerificationForWindowAsync` 绑定窗口呼出 Windows Hello。
- `src/settings.rs`、`src/logger.rs`、`src/update.rs`、`src/autostart.rs`、`src/trust.rs`、`src/ble.rs`：设置持久化、本地时区 2 MiB 轮转日志、更新检查、登录项、Windows Hello 与 BLE 扫描。

## Fluent 界面约定

共用控件和浅深主题集中在 [`src/ui.rs`](src/ui.rs)。下表使用逻辑像素，GPUI 按屏幕 DPI 换算实际像素。

| 元素 | 规格 |
| --- | --- |
| 主面板 | 420 × 680，左右留白 16，同组间距 8，组间距 16 |
| 字号 / 行高 | 辅助文字 12/16，正文 14/20，设备主标题 16/22 半粗体，副标题 20/28 |
| 页面标签页 | 48px 条 + 40px 项、14px 文字（选中 SemiBold）、16×3 强调色指示条 |
| 按钮 / 卡片 | 标准按钮高 32，左右内边距 11，圆角 4。卡片圆角 8，设置卡片内边距 16、内容间距 12 |
| 投屏 | 底栏高 46，侧栏宽 48，导航按钮点击区域 40 × 40，其他工具按钮 36 × 36 |
| InfoBar / 状态栏 | InfoBar 最小 48px 高；底部状态栏 36px、28px 条目、1×14 分隔线 |
| 开关 | 40×20 轨道，滑块静止 12px / 悬停 14px / 按下 17×14（167ms），距活动边 3px |
| 滚动条 | 右侧 12px 覆盖式栏，静止 8px 滑块（最小 30px），悬停展开、离开收缩、2s 无操作淡出 |

调色板使用 `0xAARRGGBB`，通过 `ui::argb()` 转为 GPUI 颜色。六位 RGB 字面量使用 `ui::opaque()`。主面板保持实色背景，收起时由 Win32 隐藏窗口，避免下一次打开时留下空框。

锁定卡片和悬浮提示不参与视频尺寸计算。视频通过 DirectComposition 合成到主窗口。调整这些控件时，需同时检查视频尺寸、点击命中和不同 DPI 下的遮挡关系。

品牌图标由 [生成脚本](../../scripts/generate-windows-icon.py) 生成。`assets/logo.png` 用于面板头部，`assets/icon.ico` 用于 EXE 与托盘。其余界面图标为嵌入二进制的 SVG。

## 构建与运行

在 Windows 11 x86_64（或 ARM64）上安装最新 stable Rust（MSVC 工具链）、Visual Studio Build Tools 的「使用 C++ 的桌面开发」工作负载和 CMake。无需启动 Visual Studio。x86_64 Release 构建还需要在 `PATH` 中提供 NASM；ARM64 构建需要 `clang` / `clang-cl`（Release 会直接启用原生 ARM64 汇编，不设置 `AWS_LC_SYS_NO_ASM=1`）。

以下命令均从**仓库根目录**执行。请使用 [`build.ps1`](build.ps1)，它通过 `vswhere` 定位 MSVC，设置 `C:\mcl-windows-target` 作为输出目录，并为不同构建模式配置 `aws-lc-sys`。

> 如果目标 EXE 正在运行，构建脚本会提示先从托盘退出。其他目录中的客户端可以继续运行。只想检查界面时可直接运行下方的无头测试。

```powershell
# debug 构建（无需 NASM）
powershell -ExecutionPolicy Bypass -File apps\desktop-gpui\build.ps1

# x86_64 release 构建（需要 NASM 在 PATH）
powershell -ExecutionPolicy Bypass -File apps\desktop-gpui\build.ps1 -Release

# ARM64 release 构建（需要 clang / clang-cl，实验性产物）
powershell -ExecutionPolicy Bypass -File apps\desktop-gpui\build.ps1 -Release -Arch arm64

# 构建并运行无头单元测试
powershell -ExecutionPolicy Bypass -File apps\desktop-gpui\build.ps1 -Test

# 清理 Cargo 产物
powershell -ExecutionPolicy Bypass -File apps\desktop-gpui\build.ps1 -Clean
```

产物输出到 `C:\mcl-windows-target\debug\MiConnectLite.exe` 或 `C:\mcl-windows-target\release\MiConnectLite.exe`。Release 构建无控制台窗口；需要诊断时可查看日志文件。

## 测试与门禁

Windows 客户端有独立的 Cargo 工作区。修改界面后，在已配置 MSVC 和 CMake 的 PowerShell 中运行以下命令。测试用 GPUI `TestAppContext` 绘制面板，验证浅深主题、布局和鼠标命中，不弹出真实窗口。

```powershell
Push-Location apps\desktop-gpui
try {
    cargo test --locked --features headless-tests
} finally {
    Pop-Location
}
```

提交前运行 [`gate.ps1`](../../gate.ps1) 检查两个工作区的格式、Clippy 和测试，再单独构建 `mc-daemon`。主工作区有一项测试会写入 Windows 系统剪贴板，运行前请保存需要保留的内容。

```powershell
powershell -ExecutionPolicy Bypass -File gate.ps1
cargo build --release --locked -p mc-daemon
```

无头测试不验证真实桌面合成、手机授权或媒体互通。联网登录、性能探测和需要 HEVC 样本的用例默认跳过。

## 文档截图

更新文档截图时可使用离屏模式。它跳过单实例检查、托盘与接收服务，使用演示账号、设备和记录。面板标题和设置页仍会读取本机广播名称。下面的命令为截图进程指定通用机名和独立配置目录，避免带入个人设置。

```powershell
powershell -NoProfile -Command {
    $env:COMPUTERNAME = 'Windows-PC'
    $env:APPDATA = (New-Item -ItemType Directory -Path "target\demo-$([guid]::NewGuid())" -ErrorAction Stop).FullName
    $env:LOCALAPPDATA = $env:APPDATA
    C:\mcl-windows-target\release\MiConnectLite.exe --screenshot target\screenshots | Out-Null
}
```

逐张检查 `windows-{share,clipboard,account,settings}.png`，确认没有空白页、黑边或真实的机名、账号、目录和剪贴板内容，再替换根目录 `pic` 下对应的文件。

## 联网与运行数据

自动发现受阻时，先检查[防火墙规则的作用范围](../../docs/windows-port.md#常见问题)。如需运行[配置脚本](../../tools/windows/setup-firewall.ps1)，请在管理员 PowerShell 中执行 `powershell -ExecutionPolicy Bypass -File tools\windows\setup-firewall.ps1`。

界面设置、账号凭据、设备缓存和日志路径统一记录在[数据位置](../../docs/windows-port.md#数据位置)。提交问题报告时请移除个人信息，不要上传账号文件、设备私钥或原始日志。

## 发布工作流

[上游发布工作流](https://github.com/CakeAL/mi-connect-lite/blob/v0.3.1/.github/workflows/release.yml)构建默认版本。兼容版在自己的目录内运行 `build.ps1 -Release`，将产物按 `MiConnectLite-hyperOS2_Windows.exe` 命名。发布时需把该文件的 SHA-256 写入同一版本的 `SHA256SUMS.txt`。更新器只匹配这个文件名。
