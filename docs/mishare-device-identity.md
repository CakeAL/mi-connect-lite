# 小米互传设备卡片：名称、图标与设备类型

本文汇总小米互传同账号设备卡片上「我的 MacBook」名称与图标的来源，以及当前 macOS / Windows 客户端采用的设备类型，供协议互操作与问题排查参考。文中不包含厂商二进制、抓包文件或真实设备标识。

## 结论

| 问题 | 结论 |
| --- | --- |
| 「我的 MacBook」为什么不是「本机广播名称」？ | 这行文字来自手机端 `MiShareDeviceView` 的机型文案，不是设备昵称 `nickname` |
| 改「设置 → 本机广播名称」能改它吗？ | **不能**。该设置只影响我们上报的广播名（如投屏虚拟屏标题），不改互传卡片主标题 |
| 能自定义名称或图标吗？ | 手机端 UI 没有开放；标题由 `lyraDeviceType` 映射的机型文案决定，图标由手机按类型从内置资源选择 |
| 现在两个平台分别上报什么类型？ | macOS 与 Windows 都上报 `lyraDeviceType = 14`（`TYPE_COMPUTER`），手机端显示「我的 MacBook」与 `ic_device_mac` |
| Windows 的硬件信息不同吗？ | 是。Windows 的 hardware / model / OS 仍是 `Windows`、`Windows PC` 等平台字段；它们不改变卡片的机型文案与图标 |
| 有例外吗？ | 开启手机锁屏通知同步时，承载通知的 Mesh 帧使用 `TYPE_PAD (2)` + `NotificationTrans`；妙享桌面期间只临时暂停通知，接收端剪贴板 Mesh 保持 `TYPE_COMPUTER`（相机仍按旧的分时暂停） |

## 手机端渲染规则

### 卡片标题：`global_my + getDeviceModelName(device)`

`com.miui.mishare.app.view.MiShareDeviceView.setSpanDeviceName(MiShareDevice, boolean)` 使用：

```text
displayName = Resources.getString(R.string.global_my, getDeviceModelName(device))
```

`R.string.global_my` 在 zh-rCN 下为 `"我的\n%1$s"`。方法把结果包成 `SpannableString`，对换行后的机型文字设置字号与颜色，最后写入 `mDeviceNameTv`。这里的 `%1$s` 不是 `nickname`。

`getDeviceModelName` 的规则：

1. 苹果设备（`isAppleDevice()`，含 `isMacBook()` 等）直接返回 `MiShareDevice.deviceModelName`。
2. 非苹果 PC 按 `vendorId` 选资源文案：34 → 「小米笔记本」，35 → 「Redmi笔记本」，36 → 「Xiaomi迷你主机」，其他 → 「笔记本」。
3. 其他设备走各自机型资源。

`MiShareDevice` 的 `deviceModelName` 来自 `RemoteDevice` extras 的 `"model"`；`nickname` 则变成 `deviceName`。对于本机使用的 `14` 类型，手机会走苹果机型分支，显示为 `MacBook`。没有协议字段可以直接填写互传卡片的这行文字。

### `lyraDeviceType` 的已知取值

| 值 | 手机端判断 | 含义 |
| --- | --- | --- |
| 11 | `isIPhone()` | iPhone |
| 12 | `isIPad()` | iPad |
| 13 | `isIMac()` | iMac |
| 14 | `isMacBook()` | MacBook |
| 15 | `isMacStudio()` | Mac Studio |
| 16 | `isMacMini()` | Mac Mini |
| 17 | `isMacPro()` | Mac Pro |
| 21 | `isOtherPc()` | 其他 PC（Windows PC 所属类别） |

`isAppleDevice()` 是 11–17 的并集。手机端转换 `RemoteDevice` 时，`deviceType == 2` 会设置 `isPad`，`deviceType == 4` 会设置 `vendorId = 34`，`deviceType == 21` 会设置 `is_pc = true`。

### 图标选择：`MiShareDeviceView.setDeviceIcon()`

| 判断 | `deviceType` | 图标资源 |
| --- | --- | --- |
| `isPC() && isOtherPc()` | 21 | `ic_windows_pc` |
| `isPC()`（非 OtherPc） | — | `ic_android_pc` |
| `isAndroidPad()` | — | `ic_android_pad` |
| `isIPhone()` | 11 | `ic_device_iphone` |
| `isIPad()` | 12 | `ic_device_ipad` |
| `isAppleDevice()`（其余苹果设备） | 13–17 | `ic_device_mac` |
| 其他手机 | — | `ic_android_phone` |

图标不是可上传资源，而是手机根据 `lyraDeviceType` 本地选择；类型为 14 时使用苹果电脑图标，类型为 21 时使用 Windows PC 图标。

## 当前实现（2026-12-17 起）

- `mc_proto::platform::lyra_device_type()` 在 macOS 与 Windows 上均返回 `14`（`TYPE_COMPUTER`）。Windows 的 mDNS、Hello、证书与普通 `SyncFrame` / `ReplySyncFrame` 都使用 14，不再把 21 作为 Windows 主身份。
- **通知同步的唯一例外**：开启通知同步时，接收通知的 Mesh 帧 `TrustedDeviceInfo.device_type` 使用 `TYPE_PAD (2)` 并附带 `NotificationTrans`；否则手机可能接受订阅但不推送。关闭通知后恢复使用 14。
- 妙享桌面打开时，若没有开启通知同步，同账号 Mesh 本来就是 `TYPE_COMPUTER`，与投屏主链路同类型，剪贴板继续保持连接。若通知同步已开启（它的 Mesh 是 `TYPE_PAD`），投屏期间临时停掉通知同步、用 `TYPE_COMPUTER` 重连同账号 Mesh 来维持剪贴板；最后一个媒体窗口关闭后恢复通知订阅。这时投屏主链路不再自己预注册第二条 `00150323` Mesh，全 DID 只有接收端这一条。相机仍会自己建立同步 Mesh，因此仍沿用完整的分时暂停。
- 壳启动默认保留已签发的稳定 DID；自动重签只在显式设置 `MCL_AUTO_MIGRATE_IDENTITY` 时执行。需要迁移旧证书时，请重新登录或运行 `mcl cert-enroll --force`。
- 手机端互传卡片按类型映射，故当前显示「我的 MacBook」与苹果电脑图标；这是为了保持互传、相机与通知可用而接受的显示效果，不代表 macOS 专属限制。

## 历史记录：type 21 试验（已回退）

为了让手机卡片显示 Windows 笔记本外观，Windows 曾把证书、mDNS、Hello、SyncFrame 与通知帧统一改为 21，并在启动时自动重签旧证书。该方案能在手机上显示 Windows 笔记本外观，但在本客户端上遇到未解决的问题：发送文件在逻辑连接阶段被拒绝（`peer rejected logical connection with status 2`）、手机相机不弹授权、通知订阅成功却不推送；多次重新登录和统一 21 证书后仍可复现。没有手机端固件证据，不能据此断言手机不支持 21；这是本客户端对 21 的适配未完成。2026-12-17 起暂停该试验、恢复统一 14，以优先保证互传、相机和通知可用。未来若继续推进 21，需要同时补齐相机、通知推送与文件逻辑连接适配后重新验证。

## 相关实现

- 「本机广播名称」的链路只用于广播/投屏名称，不参与 `getDeviceModelName()` 计算。
- 文件拖入/互传与设备类型的关联见 [macOS 功能清单](macos-features.md) 与 [跨平台职责](cross-platform.md)；Windows 侧说明见 [Windows 客户端](windows-port.md)。
