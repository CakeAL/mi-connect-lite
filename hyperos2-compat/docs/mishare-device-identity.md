# 小米互传设备卡片：名称、图标与设备类型

本文汇总小米互传同账号设备卡片上「我的 MacBook」名称与图标的来源，以及当前 macOS / Windows 客户端采用的设备类型，供协议互操作与问题排查参考。文中不包含厂商二进制、抓包文件或真实设备标识。

> HyperOS 2 兼容版在 REDMI Turbo 4 Pro 上的结果见[使用说明](../README.md)。下文列出的可选类型不保证会出现在这台手机的分享面板里。

## 结论

| 问题 | 结论 |
| --- | --- |
| 「我的 小米笔记本 / MacBook」为什么不是「本机广播名称」？ | 这行文字来自手机端 `MiShareDeviceView` 的机型文案，不是设备昵称 `nickname` |
| 改「设置 → 本机广播名称」能改它吗？ | **不能**。该设置只影响局域网广播名与投屏虚拟屏标题，不改同账号互传卡片主标题 |
| 能切换手机端显示的设备类型和图标吗？ | **可以**。Windows 与 macOS 均可在「设置 → 手机端设备标识符」选择 6 种纯局域网可用的计算机 `lyraDeviceType`（`21` / `14` / `13` / `15` / `16` / `17`）；已登录账号时自动重签证书生效。`4`（小米笔记本）因纯局域网会触发 `36018` P2P 冲突已暂从选项中移除，见 [Wi-Fi Direct P2P 研究](wifi-direct-p2p.md) |
| 现在两个平台默认上报什么类型？ | Windows 桌面端默认使用 Windows 笔记本（类型 21）。**底层 Windows 与 Linux 库默认 `21`（`TYPE_OTHER_PC`，手机显示「我的 笔记本」+ Windows 图标）**；**macOS 默认 `14`（`TYPE_COMPUTER`，手机显示「我的 MacBook」）** |
| 同账号卡片前缀「我的」可以自定义吗？ | **不能**。手机端固定使用 `R.string.global_my`（中文为 `"我的\n%1$s"`）；仅非同账号设备会显示对方自定义广播昵称 |
| 有例外吗？ | 开启通知同步时，类型 14 和 21 的电脑在 Mesh 注册和回复中保留各自的笔记本身份并声明 `NotificationTrans`。其他类型保留原有的平板通知模式；妙享桌面期间接收端 Mesh 整体暂停，剪贴板改由投屏协议自身的 `ProtoClipboard` 承载 |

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

`MiShareDevice` 的 `deviceModelName` 来自 `RemoteDevice` extras 的 `"model"`；`nickname` 则变成 `deviceName`。如果选择 `14` 类型，手机会走苹果机型分支，显示为 `MacBook`。没有协议字段可以直接填写互传卡片的这行文字。

### `lyraDeviceType` 的已知取值

| 值 | 手机端判断 | 含义 | 设置页可选 |
| --- | --- | --- | --- |
| 4 | `isPC()` + `vendorId = 34` | 小米笔记本（PC，纯局域网手机发电脑会触发 `36018` P2P 冲突） | 暂不开放（见 [Wi-Fi Direct P2P](wifi-direct-p2p.md)） |
| 11 | `isIPhone()` | iPhone | 否（非电脑） |
| 12 | `isIPad()` | iPad | 否（非电脑） |
| 13 | `isIMac()` | iMac | 是 |
| 14 | `isMacBook()` | MacBook（macOS 默认） | 是 |
| 15 | `isMacStudio()` | Mac Studio | 是 |
| 16 | `isMacMini()` | Mac Mini | 是 |
| 17 | `isMacPro()` | Mac Pro | 是 |
| 21 | `isOtherPc()` | 其他 PC（Windows 笔记本，`ic_windows_pc`，Windows 默认） | 是 |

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

## 当前实现（可选设备标识符）

- **默认与可选范围**：`mc_proto::platform::default_lyra_device_type()` 在 **Windows / Linux 上默认返回 `21`（`TYPE_OTHER_PC`，Windows 笔记本）**，在 **macOS 上默认返回 `14`（`TYPE_COMPUTER`，MacBook）**。Windows 与 macOS 设置页开放 6 种纯局域网双向可用的计算机 `lyraDeviceType` 选项：`21`（Windows 笔记本）、`14`（MacBook）、`13`（iMac）、`15`（Mac Studio）、`16`（Mac Mini）、`17`（Mac Pro）；`4`（小米笔记本）已暂从可选项移除，详见 [`wifi-direct-p2p.md`](wifi-direct-p2p.md)。
- **证书与全链路一致**：小米云端签发的叶子证书 `Cert3` 在主题 `CN=lyra.<hash>.<did>.<device_type>` 中绑定了设备类型，同账号握手会校验 `Hello` 与 `Cert3 CN` 一致。用户在设置页切换设备标识符后，如当前已登录小米账号，客户端会自动通过 `enroll_device_certs_with_type` 使用现有登录会话重签证书并重启后台服务（无需重新扫码）；mDNS（`00 41 <type>`）、`Hello`、`TrustedDeviceInfo`（字段 2 / 20 / 24）及跨设备相机 `distributedHardware` 报文全部跟随实际证书/配置类型。
- **通知同步与媒体协调**：开启通知同步时，类型 14 和 21 的电脑在 Mesh 注册和回复中保留各自的笔记本身份并声明 `NotificationTrans`。其他类型保留原有的平板通知模式；妙享桌面期间接收端 Mesh 暂停，投屏主链路以已签发计算机类型注册唯一 `00150323`，关闭最后一个媒体窗口后重建接收端 Mesh。每次 Mesh 重建前发送 `DEVICE_OFFLINE` 清理手机端旧类型缓存。
- **实机验证结论（Xiaomi 16 + HyperOS 4）**：
  - **`OtherPc (21)` 与 `Mac (13..=17)`**：已在 Xiaomi 16 真机验证双向文件互传（`pcmanager:miLyraShareTransfer` / `com.xiaomi.hyperConnect:miLyraShareTransfer`）均正常；`21` 在手机端显示 Windows 笔记本图标与「我的 笔记本」。
  - **`PC (4)`（小米笔记本）**：手机能正确识别「我的 小米笔记本」，且电脑 → 手机发送与妙享桌面正常；但**手机 → 电脑**在完成 `AccountPairHandshake` 后会被手机立刻以 `LOGI_CONN_DISCONNECT (reason = 36018, MISHARE_P2P_CONFLICT)` 断开并提示「设备正忙，尝试结束互联任务后重试」。原因是 HyperOS 对 `TYPE_PC (4)` 的入站互传硬性要求并发 Wi-Fi Direct P2P 链路（开源 `HyperClix` 在无并发 P2P 网卡时同样强制回落到 `OTHER_PC (21)`）。支持类型 21 的手机可用它进行纯局域网互传。部分 HyperOS 2 机型需使用 MacBook 兼容身份。
  - 历史 `type 21` 试验失败原因已全部修复：`native_camera.rs` 的 `hardware_packet` 已改为使用 `bundle.device_type`（不再硬编码 `14`），`native_send.rs` 对 PC 类型（`4` / `21`）在 `miLyraShareTransfer` 上发送 `TRUST_MISHARE (48)`。

## 相关实现

- 「本机广播名称」的链路只用于广播/投屏名称，不参与 `getDeviceModelName()` 计算。
- 文件拖入/互传与设备类型的关联见 [macOS 功能清单](macos-features.md) 与 [跨平台职责](cross-platform.md)；Windows 侧说明见 [Windows 客户端](windows-port.md)。
