# MiConnectLite 桌面壳（GPUI，Windows）

纯 Rust 的 GPUI 托盘壳：进程内直接驱动 `crates/*` 协议栈——接收服务跑在后台线程、
扫码登录跑在另一个线程，二维码本地栅格化渲染在窗口里。没有 WebView、没有 XAML、
没有子进程、没有命令行窗口。

## 与 macOS 版的对应关系

| macOS（SwiftUI 壳 + mc-ffi） | Windows（本壳） |
| --- | --- |
| 菜单栏图标 + 弹出面板 | 托盘图标 + 右下角悬浮面板 |
| `NSPasteboard` 进程内剪贴板 | `clipboard-win` 剪贴板后端 |
| `mc-ffi` C-ABI 静态库 | 直接进程内调用（无需 FFI） |
| launchd 自启 | 设置页「登录时自动启动」写 HKCU Run 键（与 `mcl install` 同一值） |
| SwiftUI 面板 / 系统通知 | 自绘 Win11 Fluent 面板 / WinRT Toast |
| 手机锁屏通知（`notifi_trans`） | 同一套 Rust 通道，WinRT Toast 展示 + 权限检测 + 点击直达独立应用窗口，验证码复制到本机剪贴板 |
| 妙享桌面主屏投屏 / 独立应用 / 应用接力 | Media Foundation（H.264/HEVC MFT，启动自动检测 HEVC 扩展缺失并一键跳转商店）、`waveOut` 音频、键鼠/IME/粘贴/底栏导航/置顶/捏合手势、四档密度与最近应用/手输包名 |
| 跨端拖拽 / 手机相机 / 跨端解锁 | `ProtoDrag` + `synergy` 拖入拖出、独立 `CameraView`（镜头切换/镜像/裁切/旋转/置顶/本地 HTTP MPEG-TS 流）、Windows Hello + CNG RSA-2048 解锁；完整对照与验收边界见 [docs/windows-port.md](../../docs/windows-port.md) 第七、八节 |

## 界面规范（WinUI 3 / Fluent 2）

所有尺寸、颜色与字阶都抄自 WinUI 3 的 theme resource，而不是凭观感调：

| 元素 | 规格 | 来源 |
| --- | --- | --- |
| 字阶 | Caption 12/16 · Body 14/20 · BodyStrong 14/20 · Subtitle 20/28 SemiLight | `TextBlock_themeresources.xaml` |
| 页面标签页 | 48px 条 + 40px 项、14px 文字（选中 SemiBold）、16×3 强调色指示条 | `NavigationView_themeresources.xaml`（Win11 设置页顶栏同款） |
| 按钮 | 32px 高、11px 左右内边距、4px 圆角；Accent / Standard / Critical | `Button_themeresources.xaml` |
| 卡片 | 4px 圆角、`CardStrokeColorDefault` 描边、`LayerFillColorDefault` 底 | `Card.xaml` |
| InfoBar 横幅 | 48px 最小高、16px 状态圆、`BodyStrong` 标题 + `Body` 正文、38px 关闭键 | `InfoBar.xaml` |
| 底部状态栏 | 36px `SolidBackgroundFillColorSecondary` 条、28px 条目、Captions 版本号、1×14 分隔线 | 紧凑 `CommandBar` 规格 |
| 空状态 | 48px 圆底图标 + `BodyStrong` 标题 + `Caption` 说明 | Win11 设置页空状态 |
| 滚动条 | 右侧 12px 覆盖式栏、静止 8px 宽圆角滑块（距边 2px、最小 30px、圆角 3px，填充 `ControlStrongFillColorDefault`）、悬停 400ms 后 167ms 变 12px 贴边、离开 500ms 缩回；无操作 2s 后整条淡出；点轨道翻页、拖滑块 1:1 跟手 | `ScrollBar_themeresources.xaml` |
| 开关 | 40×20 轨道、10px 圆角；滑块静止 12px、悬停 14px、按下 17×14（167ms），始终距活动边 3px；关=ControlAlt 系列 + ControlStrongStroke 细线，开=Accent 系列 | `ToggleSwitch_themeresources.xaml` |
| 调色板 | `Common_themeresources_any.xaml` 的 Light / Default 字典原值（`0xAARRGGBB`） | `Common_themeresources_any.xaml` |

颜色一律以 `0xAARRGGBB` 存、经 `ui::argb()` 转成 gpui 的 `0xRRGGBBAA`；
`#RRGGBB` 字面量必须走 `ui::opaque()`，否则 `argb(0xffffff)` 会变成 alpha 0
（历史上曾导致 logo 图形、停止按钮文字和登录二维码全部透明）。单测
`rgb_literals_never_go_through_argb` 与 `text_stays_readable_on_every_background`
把这两类事故钉死。

品牌图标（橙色渐变圆角方块 + 白色双向箭头 + 右下信号弧）由
`scripts/generate-windows-icon.py` 按 `scripts/generate-app-icon.swift` 的几何
生成：`assets/logo.png` 用于面板头部，`assets/icon.ico` 用于 exe 与托盘。

## 构建与运行

依赖：最新 stable Rust（MSVC 工具链）、CMake；release 构建额外需要 NASM（aws-lc-sys 用）。
界面基于上游 `gpui 0.3` / `gpui_platform 0.3`（Zed 官方 crates.io 版本）。

GitHub Actions 的 `Release MiConnectLite` 工作流只在推送 `v*` tag 或手动 `workflow_dispatch`
时触发；其 Windows job 在 `windows-latest` 上跑格式、clippy、无头测试和 release 构建，上传
`MiConnectLite-<version>-windows-x86_64.zip` 与 `.sha256`，打 `v*` tag 时随 macOS
产物一起发布。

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
`MiConnectLite.exe`。

### 为什么需要 build.ps1

1. **MSVC 环境**：`vcvars64.bat` 导出的 `INCLUDE`/`LIB`/`PATH` 必须注入，
   否则 `aws-lc-sys` 的 C 构建找不到头文件。
2. **非 ASCII 路径**：本仓库路径含中文，NASM/CMake 会失败；脚本把全部 C
   工具链产物固定到纯 ASCII 的 `C:\mcl-target`。MSVC 位置优先用 `vswhere`
   自动探测，找不到时回退到 VS 18 Enterprise 路径。
3. **aws-lc-sys 汇编开关**：debug 走 C 回退（`AWS_LC_SYS_NO_ASM=1`），
   release 必须真汇编（需要 NASM），脚本按 profile 自动切换。

### 全量门禁

在仓库根目录运行（覆盖主工作区 + 本壳的 fmt/clippy/test）：

```powershell
powershell -ExecutionPolicy Bypass -File gate.ps1
```

### 离屏截图（`--screenshot`）

```powershell
C:\mcl-target\release\MiConnectLite.exe --screenshot pic
```

生成 `windows-{share,clipboard,account,settings}.png`：面板在虚拟屏幕之外创建并以 `SW_SHOWNA` 显示
（不激活、不抢焦点，可在游戏前台时运行），每页先铺一层演示场景（运行中、同账号手机、几条传输记录、
通知同步已激活），再以 `PrintWindow(PW_RENDERFULLCONTENT)` 抓图，最后自行退出。跳过单实例检查、
托盘与接收服务，可与常驻实例并存；README 的 Windows 截图即由此生成。

### 投屏（妙享桌面）与手机相机

互传页每张设备卡片提供「投屏」「独立应用」「接力」「手机相机」「设为首选」入口：

- **链路**：复用 macOS 端同一套协议——`mc_daemon::native_mirror::MirrorController`（Lyra 控制通道 + WFD RTSP）与 `mc_daemon::native_camera::run_stream`；打开投屏或手机相机窗口期间自动暂停共享剪贴板 Mesh，窗口全部关闭后按 `mc-core::clipboard` 延迟恢复。
- **视频解码**：H.264 使用 Windows 系统自带 `CLSID_CMSH264DecoderMFT`；HEVC 通过 `MFTEnumEx` 枚举已安装的 Media Foundation HEVC 解码器（如「来自设备制造商的 HEVC 视频扩展」或显卡 MFT），启动投屏/独立应用/应用接力/手机相机时自动检测是否已安装，未安装时在主面板与投屏/相机窗口提醒并提供一键跳转 `ms-windows-store://pdp/?ProductId=9n4wgh0z6vhq` 安装。NV12 → 纯 Rust BT.709 转 BGRA 与整数框滤波下采样融合为单遍（不分配全分辨率 BGRA 中间帧），旋转/裁切/镜像与缩放全部在解码线程完成；`[profile.dev] opt-level = 2` 让普通 `cargo build` 的调试构建也保持同样的实时性能。
- **音频播放**：`mirror/audio.rs` 通过 Media Foundation 解码 AAC-LC（或直通 S16LE PCM）并经 Win32 `waveOut` 播放。AAC 输入类型现在取自系统解码器自己的 ADTS 模板并替换采样率/声道数，修复了手写媒体类型被 inbox MFT 以 `MF_E_INVALIDMEDIATYPE` 拒绝、进而整段无声的问题。默认 100% 本机音量（旧版保存的默认静音会一次性迁移为可听，显式选择的 0% 仍保留），仅调节本机音量。设置页可输入 `0–100` 的任意整数百分比并实时作用于已打开的投屏窗口。
- **渲染**：`canvas` + `window.paint_image`，每帧新纹理、旧帧 `drop_image` 回收；4ms 定时器发现新帧才 `notify`。
- **交互与输入**：左键触控/拖动、右键返回、滚轮、`Ctrl+滚轮` 双指捏合缩放、键盘与 IME 输入、`Ctrl+V` 粘贴、`Alt+方向键` 导航以及窗口置顶（`HWND_TOPMOST`）。投屏窗口**没有顶部工具栏**：参照 macOS 客户端，把返回/主页/多任务、本机音量/静音、显示密度和置顶集中到底部 54px 托盘中的一条等宽圆角 dock。Windows-only 的「行/格」倍率设置、`wheel_clicks_from_lines` 与 `ScrollRemainder` 已删除；Windows 滚轮和 macOS 一样直接把宿主原始 delta 交给共享 Rust 输入层。鼠标滚轮走“即时到位、只延迟抬手”的混合方案：Android WebView 会忽略原生注入滚轮，因此仍用触控路径，但 `wheel_swipe_path` 按每滚动行 **96 个手机像素**（标准三行一格约 **288px**）生成路径，设置页「妙享桌面滚轮速度」可在 **1–1024** 之间输入整数自由调整并立即作用于已打开窗口，默认 **96**，并让 **全部 Move 在滚轮事件内同步发出**，页面当场抵达最终位置；没有 ticker 移动阶段，也没有输入结束后继续追赶的动画。唯一延后的是手指抬起：终点保持 128ms、每 32ms 重发同坐标静止 Move 清零 Android `VelocityTracker`，最后才发 Up，因此不会被识别成点击/双击，也不会在抬手后缓慢惯性滚动。原生触控板不经过此路径，继续使用系统连续事件。Windows Precision Touchpad 的连续像素滚动**不经过滚轮行换算或 ticker 动画**：`touchpad_scroll_pixels` 按手机视频宽度/逻辑画布宽度换算，累计到约 6 逻辑像素的意图阈值后才按下，避免触控板轻触被误判。水平手势采用 macOS `MirrorTrackpadScrollStart` 的定向起手锚点：右滑从屏幕宽度 22% 处开始、左滑从 78% 处开始，预留约 78% 的横向行程，不再从屏幕中间起手走到一半就撞边停住；垂直保持光标锚点。之后立即逐事件转发原生触控板节奏的 `Down → Move… → Up`，支持惯性滚动和自然抬手。原生双指捏合缩放也按 macOS 实现：`PinchTransform` 以光标下手机像素为锚点生成宽初始跨度的两根虚拟手指，`trackpad_pinch_scale` 放大增量缩放，GPUI `on_pinch` 的 Started/Moved/Ended 映射为 pointer-down → Move → pointer-up；放大张开、缩小收拢并限制在屏幕内，鼠标 `Ctrl+滚轮` 仍保留离散缩放。解码器按窗口的**物理像素**尺寸选择下采样档位，只有缩小后仍覆盖目标像素时才减半，禁止低 DPI 纹理被 GPU 放大造成模糊；GPU 回读先按 MFT 可见输出裁切，帧回调再用控制通道的真实显示尺寸按缩放比例裁掉 D3D11 纹理右侧/底部的宏块对齐 gutter，避免底部出现一条被拉伸的填充像素带。独立应用窗口保持 **macOS 的 3:2 画布**：`1080×720`，GPUI bounds 是客户区，加 `54px` dock 后客户区 `1080×774`。现场日志证明窗口/帧尺寸本来就是正确的3:2（画布1080×721、视口3040×2032@240、源帧3072×2048）；小红书把它的 UI 以约20:9画在自己输出的画面中间，上下黑边属于 App 的 letterbox。尝试把外层改成20:9会偏离 macOS 且只改变窗口外观，所以已恢复3:2；高清3.6×请求 **3840×2560 @180 DPI**。首次打开按 macOS `MirrorWindowController` 的两阶段逻辑：手机仍报竖屏 Streaming 时先请求一次横屏视口但不标记完成；手机真正上报横屏 Streaming 后再强制发送保存的视口，修复第一次 Resize 被 HyperOS 旋转过程忽略、必须手动拖窗口才恢复的问题。独立应用（以及所有新解码器）的解码目标保存在 `MediaPipeline.fit`，不再因解码器尚未创建而丢失首次 Prepaint 的 Resize。为改善平板模式下全分辨率像素转换耗时12–23ms/帧导致的输入积压，**独立应用现在有意使用逻辑画布 `1080×720` 作为解码上限**：3072×2048 源选择 factor 2，解出1536×1024后轻微放大到窗口，换取明显更低的转换耗时和更顺滑的滚动；主投屏窗口仍按物理像素全分辨率解码，保持清晰。解码线程会解码每个访问单元但跳过已有更新帧排队时的旧画面转换，进一步限制延迟。日志记录竖屏请求、横屏再次应用、视口稳定重试和首帧尺寸。手机在竖屏/横屏间旋转时，解码帧的原生方向会立即更新窗口尺寸（不等待可能延迟的控制通道通知），主投屏窗口按新宽高比自动放大为横屏并保持居中，转回竖屏后恢复原窗口尺寸；首次竖屏也按比例收紧窗口，消除默认左右黑边。镜像窗口现已注册 `ElementInputHandler`：字母/数字等可打印字符按 macOS `insertText` 的方式发送 Android keycode 0 文本提交，中文 IME 结果经 `replace_text_in_range` 提交，硬件键码只保留给导航/编辑键和快捷键，并消费 Windows 同一按键的 `WM_CHAR` 回显避免重复输入。
- **独立应用、接力、拖拽与解锁**：同账号设备卡片的操作行直接提供「独立应用」，点击后只打开一个紧凑的「最近使用的手机应用」选择窗口（独立于投屏窗口，不弹出主屏投屏）；可从最近应用列表或手输 Android 包名选择，再直接打开独立应用窗口，行为与 macOS `RecentAppsView` 一致。另支持四档 16px 对齐显示密度（`Ctrl+- / Ctrl+= / Ctrl+0`）、应用接力、文件/文件夹拖入投屏与手机拖出文件定位，以及 Windows Hello + CNG RSA-2048 跨端解锁。
- **手机相机与本地流**：`CameraView` 支持镜头切换、镜像翻转、自动/9:16 竖屏裁切/16:9 横屏、旋转 90°/重置、置顶，以及开启本地 `127.0.0.1` HTTP MPEG-TS 流供 OBS 媒体源拉流。
- **无头测试**：覆盖 Media Foundation H.264 端到端编解码、BGRA 旋转/裁切/镜像、HEVC 商店链接与缺失错误检测、AAC ADTS 封装与音量缩放、BLE `FC66` 解析、CNG RSA-2048 270B 公钥与 256B 签名、轮转日志、`TextInput` 编辑、投屏与相机视图交互（共 61 项通过，1 项联网测试默认 ignore）。

### 无头布局测试（不弹窗）

```powershell
cargo test --locked --features headless-tests
```

通过 gpui 的 `TestAppContext` 把真实的 `RootView` 画出来（没有任何窗口显示），
用 `debug_selector` 断言 WinUI 固定几何——logo 40×40、头部按钮 32px 贴右边距、
标签页 98×40、指示条 16×3、状态栏 36px 贴底、页面正好夹在标签页与状态栏之间——
并模拟真实输入验证命中：点标签页表头必须切到那一页、点「日志」必须在状态栏上方居中弹出浮层
（页面不被挤压、点外部关闭）、滚动设置页后点开关必须翻转设置、登录页二维码必须水平居中且取消后回到面板、
模拟 Explorer 文件拖拽（`FileDropEvent`）落到发送区必须触达处理函数、比视口更长的页面必须
滚动而不是被压扁。
浅/深两主题、四个分页、空状态/横幅/重复文件名的传输记录都画一遍。

为什么需要它：「编译通过」已经两次交付过看不见的面板（文字透明、logo 空白），
而弹出真实窗口截图会打断用户。测试替身会用近似的字形宽度排版，所以断言只针对
固定尺寸与命中，不断文字宽度。默认 `cargo test` 不启用它：`gpui/test-support`
会拖进 Linux 后端 crate，显著拖慢普通测试。测试进程把 `APPDATA` 指到临时目录、
停用接收服务与原生文件对话框，不会碰用户真实设置。

## 首次联网放行

以管理员身份运行一次：

```powershell
powershell -ExecutionPolicy Bypass -File tools\windows\setup-firewall.ps1
```

## 行为说明

- 启动后只有托盘图标；左键单击在托盘上方弹出面板，再点收起。弹出按 Win11 浮出控件的动效：
  200ms 淡入并从托盘方向上升 12px；关闭 130ms 淡出下沉后再隐藏窗口。系统关闭了
  「动画效果」时直接显示/隐藏，不做动效
- ✕ 关闭按钮把面板收起到托盘；托盘右键菜单「退出」才结束进程
- 点击其他窗口或桌面时面板自动收起（与 Win11 浮出控件一致）；打开原生文件/文件夹选择框期间不会误收起；
  主面板打开时从资源管理器拖起文件不会关闭面板，可直接拖到面板内的发送区
- 主面板未打开时，从资源管理器或桌面拖起文件会在右下角托盘图标上方自动出现「MiConnectLite 快传」小窗，
  拖入文件松开即发送到首台附近设备（同账号优先）；拖拽取消或在别处松开时自动隐藏
- 「扫码登录」：面板内直接显示小米 Passport 二维码，扫码确认后自动签发
  Cert2/Cert3 并重启接收服务，手机侧立即显示为同账号可信设备
- 互传页：点击发送框选文件（或把文件拖进去）→ 点设备卡片发送；单台设备时拖入即发。
  发送框是唯一的选文件入口，标题右侧不再有第二个「选择文件」按钮；选了文件后标题右侧
  才出现「清除」
- 发送框的悬停/拖拽反馈：始终是虚线框；鼠标悬停时 150ms 渐变为强调色虚线 + 极淡强调底色，
  Explorer 拖着文件经过时底色更浓（两个叠加的渐变层）；都不会突变实线。拖拽位置由
  `on_drag_move` 判定——gpui 在拖拽期间会刻意抑制 hover，靠 hover 猜是错的
- 发送框外壳**不画边框也不留内边距**：绝对定位的覆盖层从内容盒原点起算，边框/内边距会让
  虚线外框与两个渐变层各缩进 1px、错位成「歪的双层框」；静止虚线改为独立的 size_full 层，
  三层与外壳像素级重合（`hover_tints_align_with_their_surfaces` 断言）
- 渐变层的动画 id 必须按状态区分（显示 / 离开各一个）：共用一个 id 时再次悬停会沿用上一段
  已播完的动画状态（delta=1），颜色直接跳变、不再渐变
- 悬停/拖拽的渐变层必须放在**没有内边距**的外壳里，内边距放在内容 div 上：Taffy 把绝对
  定位子元素放在内容盒原点，层会被内边距顶偏并悬出边缘（曾表现为「阴影对歪」）；
  `hover_tints_align_with_the_surfaces` 测试钉死
- 滚动条只在该页内容超出视口时存在（Win11 覆盖式，不占内容宽度），静止时隐藏：滚轮/拖动/点轨道或悬停右缘 12px 列时淡入，2s 无操作淡出；延迟（悬停展开 400ms、离开收缩 500ms、隐藏 2s）用执行器计时器以便测试时钟驱动
- 悬停/拖拽渐变用三态（静止 / 显示 / 离开）——只有两态的话，新出现的层会从「离开」动画起播（满不透明）闪一下；开关首帧同理会从「关」位滑入，所以开关记忆上一帧状态、首帧直接画目标位
- 设置页「同步手机锁屏通知」：默认关闭；开启后同账号手机在锁屏时推送的通知以
  Windows Toast 显示（首次需在手机上点允许），短信验证码自动复制到本机剪贴板且
  带 `ExcludeClipboardContentFromMonitorProcessing` 标记，不会回传手机；订阅名单在
  `%APPDATA%\mcl\notification-apps.json`，可打开编辑后「重新加载名单」
- 设置页「登录时自动启动」写 `HKCU\...\Run\MiConnectLite`，与 `mcl install` 共用同一值
- 开关状态持久化在 `%APPDATA%\MiConnectLite\settings.json`，历史设备缓存位于 `%APPDATA%\mcl\peers.json`，运行日志落盘至 `%LOCALAPPDATA%\MiConnectLite\miconnectlite.log`（超 2 MiB 自动轮转）
- 支持通过内建 `TextInput`（键盘编辑、粘贴与 IME）在界面内直接修改本机广播名称、填写手动直连 `IP:端口`、独立应用包名与音量。`TextInput` 在绘制时向 GPUI 注册 `ElementInputHandler`，让真实 Windows `WM_CHAR`/IME 提交能进入输入框（此前只有按键 `key_char`，开启中文输入法或某些键盘布局时无法打字），并抑制同一按键的 `WM_KEYDOWN` + `WM_CHAR` 重复插入；剪贴板页支持手动「连接/断开」及自动指数退避重连
