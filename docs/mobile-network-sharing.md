# 电脑直接使用手机网络共享（探索与协议分析）

本文档记录 **Windows 与 macOS 电脑不安装手机伴侣 App、直接复用手机蜂窝网络** 的技术边界、基于官方 `XiaomiPCManager 6.0.2.47`（仅只读解析）提取的 `NetCollab` / `LyraAccountApService` 架构事实，以及后续真机抓包验证清单。

> **状态声明**：当前仓库仅提供协议常量、共享状态机（[`crates/mc-core/src/hotspot.rs`](../crates/mc-core/src/hotspot.rs)）、脱敏探测命令（`mcl ap-probe`）和平台 Wi-Fi 自动接入骨架，**未在默认设置页开放正式开关**，也**未宣称已完成真机一键热点互通**。

---

## 1. 为什么裸 Wi-Fi Direct P2P 不能直接共享手机蜂窝网络？

在不安装 Android 伴侣 App 的前提下，Android 系统 `netd` **不会**对普通 Wi-Fi Direct P2P 接口（`p2p0`）做蜂窝流量 NAT 转发。能将手机蜂窝数据共享给电脑的系统级路径只有三种：

| 路径 | 手机端 NAT 转发 | 无伴侣 App 可行性 | 备注 |
| --- | --- | --- | --- |
| **裸 Wi-Fi Direct P2P (`p2p0`)** | 否 | 不可行（仅能局域互传） | 跨网/AP 隔离互传专用 |
| **SoftAP 便携热点** | 是 | 可行（官方方案） | HyperOS 通过 `LyraAccountApService` 远程拉起 |
| **USB 网络共享 (RNDIS / CDC)** | 是 | 无需协议协商 | 即插即用，带宽与稳定性最高 |
| **蓝牙 PAN** | 是 | 可行但带宽极低 | 仅适合应急文本通信 |

---

## 2. 官方 `NetCollab` / `LyraAccountApService` 架构（来自 `XiaomiPCManager 6.0.2.47`）

通过对官方安装包内 `lyra_dist_data_srv.dll`、`MiSmartShareDLL.dll` 与 `micont_rtm.dll` 的只读分析，确认小米电脑管家实现「一键连接手机网络」的完整机制如下：

1. **服务与注册表标识**
   - Lyra 服务名：`com.xiaomi.bluetooth:LyraAccountApService`（车载变体：`com.mi.car.micarwifi`）
   - `DistData` 服务注册项（`lyra_dist_data_srv.dll`）：哈希 `50aa84a5425a7db9c28521fa90fbe8d1`，`service_id = 3`，`desc = "LyraAccountApService"`，通道 `["1", "2"]`
   - 同步数据键（`NcApInfoSync`）：`public_ap_info`、`public_ap_ssid`、`public_ap_mac`、`public_ap_24G_mac`
2. **BLE 优先控制面（无需小米私有网卡驱动）**
   - 广播：`0000fc66-0000-1000-8000-00805f9b34fb`（`0xFC66`）
   - GATT 控制服务：`0000fcc0-0000-1000-8000-00805f9b34fb`（短）/ `0000fcc0-36a2-11ea-8467-484d7e99a198`（完整）
   - Read/Notify 特征值：`00000001-09da-4bed-9652-f507366fcfc5`
   - Write 特征值：`00000002-09da-4bed-9652-f507366fcfc5`
   - 当电脑离线或需要建链时，`NCLyraManager` 明确选择 BLE 通道（日志：`wlan create by p2p, select ble channel`），然后经 `NCMessageManager` 发送：
     1. `RequestPhoneNetStatus` — 查询手机蜂窝与热点状态
     2. `RequestStartHotspot(PhoneAutoHotspot, FrequencyBand)` — 请求手机开启便携热点
     3. 收到 `OnHotspotSuccess`（状态进入 `kPasswordGot`，含临时 `ssid` 与 `password`）
     4. 电脑端调用系统原生 Wi-Fi API 连接该热点
3. **统一状态机生命周期**（已实现于 `mc-core::hotspot::PhoneHotspotStateMachine`）
   - `Idle` → `Probing` → `RequestingHotspot` → `PasswordGot` → `JoiningWifi` → `Connected` → `Disconnecting` → `Restoring`
   - 30 秒超时自动回退；若蓝牙关闭则立即中止在途请求；有线以太网活跃时保留原 LAN 路由不强行切换。

---

## 3. Windows 与 macOS 平台 API 与权限矩阵

| 平台 | Wi-Fi 接入 / 恢复 API | 权限要求 | 蓝牙前提 |
| --- | --- | --- | --- |
| **Windows 10/11** | WinRT `Windows.Devices.WiFi.WiFiAdapter` / `WlanApi` | 无需厂商驱动；需系统无线开关开启 | 需蓝牙开启以建 `0xFCC0` 通道 |
| **macOS 14+** | `CoreWLAN` (`CWWiFiClient`) + `Network` (`NWPathMonitor`) | 读取原 Wi-Fi SSID 并自动恢复需授予「定位服务」权限 | 需授予蓝牙权限以使用 `CBCentralManager` / `CBPeripheralManager` |

---

## 4. 脱敏真机探测与后续抓包验证清单

可使用内置脱敏探针命令确认环境与设备发现情况（绝不打印 SSID、PSK、BSSID 或账号 token）：

```sh
./target/release/mcl ap-probe --seconds 5
```

若后续希望补齐 `NCMessageManager` 的确切线缆字节，请在受控测试网络中记录：

1. 同账号手机与电脑配对建立 `0xFCC0` GATT 通道时交换的 MTU 与服务发现列表；
2. 发起 `RequestPhoneNetStatus` 与 `RequestStartHotspot` 的消息头字段号与字节序（**提交前务必移除真实 SSID、密码、BSSID、MAC、账号 UID**）；
3. 手机开启 2.4 GHz / 5 GHz 热点后 `OnHotspotSuccess` 返回字段的 Protobuf/TLV 结构；
4. 电脑端断开热点后自动恢复原 Wi-Fi SSID 的耗时间隔与失败回退行为。
