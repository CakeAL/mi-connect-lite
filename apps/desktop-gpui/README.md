# MiConnect Lite 桌面壳（GPUI，Windows）

纯 Rust 的 GPUI 托盘壳：进程内直接驱动 `crates/*` 协议栈——接收服务跑在后台线程、
扫码登录跑在另一个线程，二维码本地栅格化渲染在窗口里。没有 WebView、没有 XAML、
没有子进程、没有命令行窗口。

## 与 macOS 版的对应关系

| macOS（SwiftUI 壳 + mc-ffi） | Windows（本壳） |
| --- | --- |
| 菜单栏图标 + 弹出面板 | 托盘图标 + 右下角悬浮面板 |
| `NSPasteboard` 进程内剪贴板 | `clipboard-win` 剪贴板后端 |
| `mc-ffi` C-ABI 静态库 | 直接进程内调用（无需 FFI） |
| launchd 自启 | 注册表 Run 键（`mcl install`） |

## 构建与运行

依赖：Rust MSVC 工具链、CMake；release 构建额外需要 NASM（aws-lc-sys 用）。

### 常用命令

```powershell
# debug 构建（无需 NASM，aws-lc-sys 走 C 回退）
powershell -ExecutionPolicy Bypass -File apps\desktop-gpui\build.ps1

# release 构建（需要 NASM 在 PATH）
powershell -ExecutionPolicy Bypass -File apps\desktop-gpui\build.ps1 -Release

# 构建并跑单元测试
powershell -ExecutionPolicy Bypass -File apps\desktop-gpui\build.ps1 -Test

# 清理构建产物
powershell -ExecutionPolicy Bypass -File apps\desktop-gpui\build.ps1 -Clean
```

产物固定输出到 `C:\mcl-target\debug\` 或 `C:\mcl-target\release\` 下的
`mcl-desktop-gpui.exe`。

### 为什么需要 build.ps1

1. **MSVC 环境**：`vcvars64.bat` 导出的 `INCLUDE`/`LIB`/`PATH` 必须注入，
   否则 `aws-lc-sys` 的 C 构建找不到头文件。
2. **非 ASCII 路径**：本仓库路径含中文，NASM/CMake 会失败；脚本把全部 C
   工具链产物固定到纯 ASCII 的 `C:\mcl-target`。
3. **aws-lc-sys 汇编开关**：debug 走 C 回退（`AWS_LC_SYS_NO_ASM=1`），
   release 必须真汇编（需要 NASM），脚本按 profile 自动切换。

### 全量门禁

在仓库根目录运行（覆盖主工作区 + 本壳的 fmt/clippy/test）：

```powershell
powershell -ExecutionPolicy Bypass -File gate.ps1
```

## 首次联网放行

以管理员身份运行一次：

```powershell
powershell -ExecutionPolicy Bypass -File tools\windows\setup-firewall.ps1
```

## 行为说明

- 启动后只有托盘图标；左键单击在托盘上方弹出面板，再点收起
- ✕ 关闭按钮把面板收起到托盘；托盘右键菜单「退出」才结束进程
- 「扫码登录」：面板内直接显示小米 Passport 二维码，扫码确认后自动签发
  Cert2/Cert3 并重启接收服务，手机侧立即显示为同账号可信设备
- 开关状态持久化在 `%APPDATA%\MiConnectLite\settings.json`