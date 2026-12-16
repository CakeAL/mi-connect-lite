# 小米互传设备卡片：名称、图标与设备类型

本文记录 2026-12-14 在 Xiaomi 15（HyperOS）上对小米互传同账号设备卡片「我的 MacBook」的名称、图标来源排查，供 macOS / Windows 维护参考。本文只记录观察结论与手机端映射规则，不含厂商二进制、抓包文件或真实设备标识。

## 结论速览

| 问题 | 结论 |
| --- | --- |
| 「我的 MacBook」为什么不是「本机广播名称」？ | 这行文字来自手机端 `MiShareDeviceView` 的机型文案，不是设备昵称（`nickname`） |
| 改「设置 → 本机广播名称」能改它吗？ | **不能**。该设置只影响我们上报的广播名（例如投屏虚拟屏标题），不改互传卡片主标题 |
| 能自定义名称或图标吗？ | 手机端 UI 没有开放自定义；名称由 `lyraDeviceType` 映射的机型文案决定，图标也由手机按 `lyraDeviceType` 从内置资源选择 |
| 现在是哪种类型？ | `lyraDeviceType = 14` → 手机判定为 MacBook → 图标 `ic_device_mac`，文案「我的 MacBook」 |
| Windows 版本能显示 Windows 图标吗？ | 可以。Windows 构建已按 `lyraDeviceType = 21`（OtherPc）上报 → 手机内置 `ic_windows_pc` 图标；文案为「我的 笔记本」（默认非苹果 PC 文案）。**尚未在真机验证图标、投屏、拖拽是否放行** |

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

## 最终决定：全平台统一 type 14（2026-12-17）

**当前有效实现为 `mc_proto::platform::lyra_device_type() == 14`（TYPE_COMPUTER），Windows 不再上报 21。唯一例外是通知同步帧：开启通知同步时，`SyncFrame` / `ReplySyncFrame` 的 `TrustedDeviceInfo.device_type` 必须为 `TYPE_PAD (2)` 并附带 `NotificationTrans`，否则手机虽然接受订阅却不下发推送。** Windows 的 hardware/model/OS 等描述字段仍保留 `Windows` / `Windows PC`；手机互传卡片的图标与标题由 `device_type` 本地映射，因此主投屏/互传通常显示「我的 MacBook」和苹果电脑图标，通知同步期间手机可能把该 DID 视为平板。这是 HyperOS 通知路由要求，不是把互传主身份改成21。

### type 21（OtherPc）试验记录

为了让手机卡片显示「我的笔记本」和 `ic_windows_pc`，Windows 曾把证书、mDNS、Hello、SyncFrame、ReplySyncFrame 与通知帧全部统一成 21，并在启动时自动把旧证书重签为 21。该方案在 Xiaomi 16 真机上确认能显示 Windows 笔记本外观，但在本客户端上出现以下未解决问题：

1. **直接互传失败**：发送文件到 Xiaomi 16 在逻辑连接阶段被拒绝，错误为 `peer rejected logical connection with status 2`。尝试把 Windows 文件传输服务端点优先切到 `pcmanager:miLyraShareTransfer` 并在同一认证记录上回退尝试其他 `miLyraShareTransfer` 服务名，仍未解决。
2. **手机相机不弹授权提示**：打开手机相机时，手机经常不出现分布式相机硬件关联确认。曾怀疑 `sync_camera_peer` 在相机启动时发送 `DEVICE_OFFLINE → online` 导致竞争，并把相机同步改为不发送离线帧，但问题仍存在。
3. **通知订阅成功但不推送**：`NotificationTrans` 服务声明能让手机接受订阅请求，实际锁屏通知不会经局域网下发。无论是通知帧上报21还是后来全平台主身份改14，只要通知帧也是14就会复现；恢复旧实现的 TYPE_PAD (2) 通知帧覆盖才是 HyperOS 局域网推送所需。该覆盖会仅影响通知同步期间的可见类型，属于协议必要例外。
4. 多次重新扫码登录、重新签发 21 证书（Hello 与 Cert3 CN 均为 21）、保持同一 DID 后问题仍能复现，因此不能简单归因于旧证书或旧二进制。

**证据边界**：以上是当前客户端在真实 Xiaomi 16 上观察到的兼容性故障。没有逆向 HyperOS/系统互传 APK，也没有手机端日志，不能据此断言“手机固件不支持 21”或“系统没有开放权限”。21 可能要求本客户端尚未实现的额外能力字段、路由声明或握手流程；具体根因仍待定位。此前 2026-12-16 在临时 profile 中 `native-send` 使用新 21 身份成功写过测试文件，与后来 Windows 壳内统一 21 的稳定失败也不一致，不能再用那条记录证明功能可用。

### 当前取舍

优先保证直接互传、相机和通知可用，统一使用已被现有功能路径验证的 type 14。壳启动默认保留已签发的稳定 DID；自动重签只在显式设置 `MCL_AUTO_MIGRATE_IDENTITY` 时执行，避免每次启动更换 DID 让手机端订阅与分享目标失效。需要迁移旧 21 证书时请重新登录或运行 `mcl cert-enroll --force`。投屏预注册与 ReplySyncFrame 也必须跟当前是否有通知同步一致地选择 14 或 `TYPE_PAD(2)+NotificationTrans`，投屏主链路同时接受手机分享，并把完成文件交回原来的 `ServiceEvent::FileReceived` 通知队列。`HyperOS` 不接受 `TYPE_PAD(2)` 下的 `com.xiaomi.mirror:synergy` 投放，因此电脑向手机拖入文件建链前会在这条已有认证的投屏主链路上临时切回 type 14，通道建立或失败后再恢复通知身份；真机需同时复验拖入投放、期间通知与结束后的通知恢复。这不是“21 已被证明不可能”，而是暂停 21 兼容性试验、恢复可用功能；以后若继续做 21，需要同时补齐相机、通知推送与文件逻辑连接的适配并重新真机验收。

## 历史记录：Windows 端 type 21 试验（2026-12-16，已回退）

- macOS 客户端继续上报 `device_type = 14`：手机端判定为 `isMacBook()`，卡片标题是「我的 MacBook」，图标是 `ic_device_mac`；不增加「伪装成 Windows 电脑」选项。
- Windows 构建（`cfg!(windows)`）通过 `mc_proto::platform::lyra_device_type()` 统一上报 **`21`（OtherPc）**：
  - mDNS 的 `ComputerAdvert` 以 `00 40 15` / `00 41 15` 广播；`ComputerAdvert::parse` 同时接受 14 与 21，`computer_record` 会把广播类型固定为当前平台类型；
  - Hello 的 `DeviceInfo.device_type`（field 5）**跟随本地证书类型**（新 Windows 证书 21、旧证书 14）。2026-12-16 在 Xiaomi 16 上实测：Hello 报 21 而证书 CN 为 14 时，手机会在 `AccountPairHandshake ClientFinished` 以 `alert status 202` 拒绝；Hello=14 后旧证书握手恢复。Windows 新签发现在以 `deviceType=21` 申请证书并校验返回 CN 类型，Hello=21 可与证书匹配；
  - `00150323` 的 `SyncFrame` / `ReplySyncFrame` 中 `TrustedDeviceInfo.device_type`（field 2）为 21。
- 手机端由此走到 `isOtherPc()` 分支：
  - 图标变为手机内置的 **`ic_windows_pc`**，无需客户端提供图片；
  - 标题变为「我的 笔记本」（默认的 `pc_device_model_name`）；
  - 若额外提供厂商 ID，可能显示「小米笔记本」「Redmi笔记本」等，但不是任意可填写的名称。
- 旧缓存清理：Windows 构建在建立 Mesh 后的首个 `SyncFrame` / `ReplySyncFrame` 之前先发 `ChangeNotifyFrame(DEVICE_OFFLINE)`，让手机 `lyra-net-repo` 清掉旧版本上报的 14 后再以 21 上线；通知同步开关切换沿用已有的离线 → `SyncFrame` 流程。
- **统一 type 21（OtherPc）**：Windows 的 mDNS/Hello/证书/SyncFrame/ReplySyncFrame/通知帧全部必须保持21，不得回退14或TYPE_PAD2。壳启动时若证书类型与当前平台不符会自动用保存账号重签并重启。设备卡片显示「我的笔记本」。直接发送仍有 `peer rejected logical connection with status 2`，该逻辑连接错误不能通过把身份改回14规避，需继续在握手/目标服务层定位。
- 云证书 CN 中的设备类型随平台：Windows 新签发用 `21`（`enroll_device_certs` 取 `mc_proto::platform::lyra_device_type()`，`fetch_cert3` 校验返回 CN 的设备类型等于请求值）；macOS 仍为 14。旧 Windows 证书（CN=14）曾使 Hello 继续上报 14（mDNS/SyncFrame 却上报 21），导致手机偶发识别为 MacBook。Windows 壳现会在启动时检查证书类型：若与本平台 21 不符且存在已保存账号会话，后台自动重新签发 21 的新证书并重启服务；不再要求用户先退出再手动登录。
- **验证状态**：Rust 单元测试与本地环回测试通过。2026-12-16 真机结果：旧证书 CN=14 而 Hello=21 时 `native-send` 稳定复现 `peer rejected AccountPairHandshake ClientFinished with alert status 202`；全量临时 14 时一次 `native-send` 完整成功。用现有账号会话在临时 profile 成功签发 `deviceType=21` 的 Cert3（CN 以 21 结尾），以该新身份 `native-send` 向 Xiaomi 16 完整成功（`trust_level = 10`，手机接受并写入 34B 文件）。**尚未在真实 Xiaomi 手机上验证 Windows 图标是否出现，以及 `DeviceManager` 是否以 21 放行妙享桌面、拖拽和 `com.xiaomi.mirror:synergy`**。此前 `device_type=2` 时手机曾拒绝协同通道：`channel_confirm_lookup ... result=unsupported device_type=2`、`reason=peer_device_type_unsupported refuse_code=3`。**不能把「图标能显示」当作「功能可用」。**

## 相关实现与验证记录

- 跨端文件拖拽真机结论与 `device_type=14` 的约束见 [macOS 客户端功能清单](macos-features.md) 第五节与 [跨平台职责表](cross-platform.md)。
- 「本机广播名称」的代码链路（`AppModel.deviceName` → `--name` → `MirrorStartOptions.deviceName` → `device_name` → `MirrorOptions.name`）只用于广播/投屏名称；它不参与上面的 `getDeviceModelName()` 计算。
- 若未来拿到 Windows 设备在有账号小米互传面板上的实际截图/日志，应优先在同一个 `MiShareDeviceView` 的 `lyraDeviceType` 与方法入口上确认，而不是凭类型枚举猜测。
