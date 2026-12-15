# 小米互传设备卡片：名称、图标与设备类型

本文记录 2026-12-14 在 Xiaomi 15（HyperOS）上对小米互传同账号设备卡片「我的 MacBook」的名称、图标来源排查，供 macOS 维护与 Windows 端迁移参考。本文只记录观察结论与手机端映射规则，不含厂商二进制、抓包文件或真实设备标识。

## 结论速览

| 问题 | 结论 |
| --- | --- |
| 「我的 MacBook」为什么不是「本机广播名称」？ | 这行文字来自手机端 `MiShareDeviceView` 的机型文案，不是设备昵称（`nickname`） |
| 改「设置 → 本机广播名称」能改它吗？ | **不能**。该设置只影响我们上报的广播名（例如投屏虚拟屏标题），不改互传卡片主标题 |
| 能自定义名称或图标吗？ | 手机端 UI 没有开放自定义；名称由 `lyraDeviceType` 映射的机型文案决定，图标也由手机按 `lyraDeviceType` 从内置资源选择 |
| 现在是哪种类型？ | `lyraDeviceType = 14` → 手机判定为 MacBook → 图标 `ic_device_mac`，文案「我的 MacBook」 |
| 迁移 Windows 时能显示 Windows 图标吗？ | 可以走 `lyraDeviceType = 21`（OtherPc）→ 手机内置 `ic_windows_pc` 图标；文案为「我的 笔记本」（默认非苹果 PC 文案）。**此路线尚未在真机验证投屏、拖拽是否放行** |

## 现场观察

- 本机「设置 → 本机广播名称」与 `mcl.deviceName` 已经改成与 `MacBook` 完全不同的名字并重启服务；macOS 日志可见新名称的 mDNS 广播，投屏虚拟屏标题也已是新名称。
- 手机「小米互传」的同账号设备卡片仍然显示两行：第一行「我的」，第二行「MacBook」。
- 手机 logcat 中能看到：
  - `MiShareTransmissionView: lyraDeviceType=14`
  - `MiShareDeviceView: setSpanDeviceName: 我的\nMacBook`
  - `12-14 21:49:05.746` 等时间点，卡片刷新后仍为上述文字。
- 所以「同账号」只是让手机把本机显示在互传面板里；**「我的」前缀与「MacBook」机型名都是手机端 UI 文案**，与账号昵称或我们的广播名无关。

## 手机端渲染路径

以下来自手机 HyperOS 的系统组件与 MIUI framework 的逆向阅读，作为线缆/展示协议的参考资料。

### 1. 卡片标题：`global_my + getDeviceModelName(device)`

`com.miui.mishare.app.view.MiShareDeviceView.setSpanDeviceName(MiShareDevice, boolean)`：

```text
displayName = Resources.getString(R.string.global_my, getDeviceModelName(device))
```

- `R.string.global_my` 在 zh-rCN 下为 `"我的\n%1$s"`（framework-ext-res 的 `string/global_my`，资源 ID `0x110f0453`）。
- 方法随后把结果包成 `SpannableString`，对换行后的机型文字设置字号与颜色，最后写入 `mDeviceNameTv`。
- 这里的 `%1$s` 不是 `nickname`，而是下一节 `getDeviceModelName()` 的结果。

### 2. `getDeviceModelName()` 的规则

`MiShareDeviceView.getDeviceModelName(MiShareDevice)`：

1. 苹果设备（`isAppleDevice()` 为真，包括 `isMacBook()` 等）直接返回 `MiShareDevice.deviceModelName`。
2. 非苹果 PC 按 `vendorId` 选资源文案：
   - 34 → `pc_xiaomi_device_model_name`：中文「小米笔记本」；
   - 35 → `pc_redmi_device_model_name`：中文「Redmi笔记本」；
   - 36 → `mini_pc_xiaomi_device_model_name`：中文「Xiaomi迷你主机」；
   - 其他 → `pc_device_model_name`：中文「笔记本」。
3. 其他设备走各自机型资源。

`MiShareDevice` 的 `deviceModelName` 来自 `RemoteDevice` extras 的 `"model"`。在手机端把 `RemoteDevice` 转成 `MiShareDevice` 的构造代码中：

- `nickname` → `deviceName`；
- `model` → `deviceModelName`；
- `key_device_type` → `lyraDeviceType`；
- `verdor_id` → `vendorId`。

Android 平板和苹果手机会使用不同的字段；对于本机的 `14` 类型，苹果分支使用的 `model` 是由设备类型生成的机型名，所以显示为 `MacBook`。**没有任何字段直接对应互传卡片这行可自由填写的文字**。

### 3. `lyraDeviceType` 的已知取值

`MiShareDevice` 的判断方法：

| 值 | 判断 | 含义 |
| --- | --- | --- |
| 11 | `isIPhone()` | iPhone |
| 12 | `isIPad()` | iPad |
| 13 | `isIMac()` | iMac |
| 14 | `isMacBook()` | MacBook |
| 15 | `isMacStudio()` | Mac Studio |
| 16 | `isMacMini()` | Mac Mini |
| 17 | `isMacPro()` | Mac Pro |
| 21 | `isOtherPc()` | 其他 PC（Windows PC 走这一类） |

`isAppleDevice()` 为上述 11–17 的并集；`isPC()` 则代理 `RemoteDevice.isPC()`。手机端转换 `RemoteDevice` 时，`deviceType == 2` 会设置 `isPad`，`deviceType == 4` 会设置 `vendorId = 34`，`deviceType == 21` 会设置 `is_pc = true`。

### 4. 图标选择：`MiShareDeviceView.setDeviceIcon()`

手机端按以下优先级选内置图标（对应 `MiShareDeviceView.setDeviceStyle()` 传入的样式）：

| 判断 | `deviceType` | 图标资源 |
| --- | --- | --- |
| `isPC() && isOtherPc()` | 21 | `ic_windows_pc`（`0x110803b4`） |
| `isPC()`（非 OtherPc） | — | `ic_android_pc` |
| `isAndroidPad()` | — | `ic_android_pad` |
| `isIPhone()` | 11 | `ic_device_iphone` |
| `isIPad()` | 12 | `ic_device_ipad` |
| `isAppleDevice()`（其余苹果设备） | 13–17 | `ic_device_mac` |
| 其他手机 | — | `ic_android_phone` |

也就是说，**图标不是可上传的资源**，而是手机根据 `lyraDeviceType` 本地选出的；当类型是 14 时使用苹果电脑图标，类型是 21 时使用 Windows PC 图标。

## 对 Windows 迁移的意义

- 现在的 macOS 客户端把 `device_type` 固定上报为 `14`。这在手机端 UI 里是「MacBook」的语义（`isMacBook()` 为真），因此卡片标题是「我的 MacBook」，图标是 `ic_device_mac`。
- 未来的 Windows 客户端如果按 **`device_type = 21`（OtherPc）** 上报，手机端会走到 `isOtherPc()` 分支：
  - 图标变为手机内置的 **`ic_windows_pc`**，无需客户端提供图片；
  - 标题变为「我的 笔记本」（默认的 `pc_device_model_name`）；
  - 若额外提供厂商 ID，可能显示「小米笔记本」「Redmi笔记本」等，但不是任意可填写的名称。
- 设备类型通常不只在应用层显示：mDNS 广播、Hello 设备信息、`00150323` 的 `SyncFrame` 都带设备类型。Windows 端需要在这些路径统一改为 21 后再做联调；云证书 CN 中的设备类型是否适合随之迁移，需要单独验证，不建议直接修改。
- 真机已有的限制：手机端 `lyra-net-repo` 对已在线设备会缓存 `device_type`，仅在 `SyncFrame` 中改值不会生效；必须先用 `ChangeNotifyFrame(DEVICE_OFFLINE)` 让旧条目下线，再以新类型重新上线。此前 `device_type=2` 时手机拒绝协同通道：`channel_confirm_lookup ... result=unsupported device_type=2`、`reason=peer_device_type_unsupported refuse_code=3`。**21 是否会被 `DeviceManager` 放行、妙享桌面和 `com.xiaomi.mirror:synergy` 是否正常，都还没有真机结论，不能把「图标能显示」当作「功能可用」。**
- 因此在没有真机验证前，不建议在 macOS 设置里增加「伪装成 Windows 电脑」选项；它可能会破坏目前已经打通的投屏/拖拽路径。

## 相关实现与验证记录

- 跨端文件拖拽真机结论与 `device_type=14` 的约束见 [macOS 客户端功能清单](macos-features.md) 第五节与 [跨平台职责表](cross-platform.md)。
- 「本机广播名称」的代码链路（`AppModel.deviceName` → `--name` → `MirrorStartOptions.deviceName` → `device_name` → `MirrorOptions.name`）只用于广播/投屏名称；它不参与上面的 `getDeviceModelName()` 计算。
- 若未来拿到 Windows 设备在有账号小米互传面板上的实际截图/日志，应优先在同一个 `MiShareDeviceView` 的 `lyraDeviceType` 与方法入口上确认，而不是凭类型枚举猜测。
