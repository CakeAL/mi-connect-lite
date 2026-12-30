# MiConnectLite — HyperOS 2 Compatibility Edition

**简体中文** · [English](README.en.md) · [返回项目首页](../README.md) · [MIT 许可证](LICENSE)

**v0.3.1 · Windows x64**　[首次使用](#首次使用) · [MacBook 兼容互传](#macbook-兼容互传) · [实测结果](#兼容性) · [已知限制](#已知限制) · [从源码构建](#从源码构建)

这是一份基于 [CakeAL/mi-connect-lite](https://github.com/CakeAL/mi-connect-lite) 0.3.1 的非官方 Windows 兼容版。它直接使用手机自带的小米互传和设备互联，无需安装手机伴侣应用。界面为中文。项目与小米公司无隶属或授权关系。

## v0.3.1 更新

- 投屏优先使用 TCP，断流时尝试重连或切回 UDP。主投屏窗口采用 DirectComposition 渲染，调整大小时保持手机画面比例。
- 改进触控与第三方文件管理器拖拽快传。保留 HyperOS 2 的同账号兼容互传、剪贴板、独立应用和接力窗口适配。
- Windows x64 更新仅识别同一上游版本中配套发布的 `MiConnectLite-hyperOS2_Windows.exe` 和 `SHA256SUMS.txt`。缺少专属文件时会保留当前版本。

## 兼容性

v0.3.1 已在 **REDMI Turbo 4 Pro（HyperOS 2.0.216.0.VOLCNXM）** 上实测。以下记录仅适用于本次使用的机型和系统。

| 功能 | 实测结果与使用方式 |
| --- | --- |
| 文件和照片双向互传 | 两个方向均有成功记录。手机能看到电脑时，点选后仍可能等待或发送失败。 |
| 跨设备剪贴板 | 在手机和电脑之间双向复制、粘贴文本。 |
| 妙享桌面 | 在电脑上查看并操作手机屏幕。 |
| 独立应用 | 在手机设备卡片点「独立应用」即可打开应用窗口。最近应用列表查询可能返回 15021，仍可使用常用应用入口。 |
| 应用接力 | 在电脑上继续使用手机应用，接力窗口可完整显示。 |

### 已知限制

- **融合设备中心仍搜不到电脑。** 可以使用小米互传分享面板传文件，或在电脑端发起投屏。分享面板也找不到电脑时，请查看 [MacBook 兼容互传](#macbook-兼容互传)。
- 回传偶发失败时，请结束投屏或接力，等剪贴板连接恢复，再重新打开手机分享面板尝试。此步骤用于排查，尚未确定失败原因。
- 本次相机测试中，手机拒绝了 720p 预览配置（-10087）。跨设备通知同步仍待验证。文件收件提醒与手机通知同步分别设置。
- 投屏窗口内的 Ctrl+C 快捷键和图片复制尚未逐项验证。

## 首次使用

1. 在 Windows 11 x64 上，打开 [Releases](https://github.com/CakeAL/mi-connect-lite/releases) 查找 `MiConnectLite-hyperOS2_Windows.exe`。如果当前版本没有这个附件，可[从源码构建](#从源码构建)。将程序放在固定目录，先从托盘退出旧客户端，再双击兼容版 EXE，单击托盘图标打开面板。关闭面板会保留后台服务，从托盘选择「退出」才会结束程序。`mcl-windows.exe` 为可选命令行工具。
2. 电脑与手机连接同一可信局域网，开启 WLAN 和蓝牙。手机打开「设备互联」「小米互传」「跨设备剪贴板」，按需启用「妙享桌面」与「应用接力」。小米互传保留「仅同账号设备」。
3. 已在此兼容版登录的电脑可沿用设置。首次使用请在「账号 → 扫码登录」登录手机所用的小米账号，按手机提示授权。保留电脑的同账号限制。
4. 先从电脑向手机发一个小文件，再从手机「相册」或「文件管理 → 分享 → 小米互传」发回。默认收件目录为 `%USERPROFILE%\Downloads\MiConnectWindows`。最后在手机便签和电脑记事本各复制一段普通文本，验证双向粘贴。

## MacBook 兼容互传

手机的相册或文件管理找不到电脑时，可以试用这个选项。它适用于 Windows 电脑，无需实体 Mac。

**使用条件**　兼容版已使用 Windows 笔记本身份（类型 21）登录，且原版已在同一 Windows 用户下签发过同一小米账号的 MacBook 身份（类型 14）。

1. 完成传输，关闭投屏和相机窗口，从托盘退出原版。
2. 在兼容版中打开 **设置 → 设备与隐私 → MacBook 兼容互传**。手机端保持「仅同账号设备」。
3. 在手机上重新打开「相册」或「文件管理 → 分享 → 小米互传」，选择 **我的 MacBook** 发回一个小文件。
4. 若要恢复只使用 Windows 身份，关闭同一个开关即可。

- 开关默认关闭。开启后，互传和剪贴板只读复用已有类型 14 身份，投屏等媒体会话继续用类型 21。仅运行一个收件入口。
- 在全新电脑上，单独解压本包不会生成原版身份。若缺少任一身份或账号不符，请关闭此开关。不要复制其他电脑的证书或私钥。「手机端设备标识」会更换主身份并可能重签证书，请勿用它代替兼容开关。
- 「本机名称」留空会跟随计算机名。电脑发给同账号手机的文件和照片会在认证后使用当前 Windows 用户名作为发送方名称。手机决定是否显示该字段，选设备时的卡片仍可能写着「我的 MacBook」。

## 维护与排查

- 本版设置在 `%APPDATA%\mcl-windows`，原版身份目录为 `%APPDATA%\mcl`。日志在 `%LOCALAPPDATA%\MiConnectLiteWindows\miconnectlite.log`。反馈问题时请注明操作时间和方向，隐去账号、设备标识和个人内容。
- 找不到设备时，先检查网络隔离、同账号设置和电脑是否运行多个客户端。默认使用 UDP 5353 发现、UDP 60564 接收。不要为排查而关闭防火墙或打开所有人可见。
- 如缺少 `VCRUNTIME140.dll`，安装微软 [Visual C++ x64 运行库](https://learn.microsoft.com/cpp/windows/latest-supported-vc-redist)。Windows N 需具备相应媒体组件。
- 本地构建未经代码签名。请核对随包提供的 SHA-256 清单。设置中可关闭自动检查和预下载。在线更新需要校验通过并确认重启。手动回退时先从托盘退出，将原来的桌面程序和命令行程序一起换回，保留本机配置和证书。

## 从源码构建

源码包内没有预编译程序。进入本版目录（仓库内为 `hyperos2-compat`），准备 Rust stable MSVC、Visual Studio C++ 生成工具、Windows SDK、CMake 和 NASM。在该目录运行 PowerShell。

```powershell
.\apps\desktop-gpui\build.ps1 -Test
.\apps\desktop-gpui\build.ps1 -Release
cargo build --locked --release -p mc-daemon
```

桌面端默认产物为 `C:\mcl-windows-target\release\MiConnectLite.exe`，命令行产物为 `target\release\mcl.exe`。需要单独发布桌面端时，可用[打包脚本](scripts/package-windows.ps1)替代上面的桌面端 Release 构建命令。运行 `.\scripts\package-windows.ps1`，即可在 `dist\` 中生成 `MiConnectLite-hyperOS2_Windows.exe` 和对应的 `.sha256` 校验文件。本版有独立的清单和锁文件，运行命令前请确认当前目录。参见[验收与排查记录](docs/hyperos2-windows.md)和[维护与验证步骤](INTEGRATION.md)。
