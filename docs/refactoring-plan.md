# 性能与共用重构现状

> 更新：2026-12-24
>
> 范围：Rust workspace、macOS Swift 客户端、Windows GPUI 壳

本文替代早期“待评审”的重构方案，只记录**当前已经落地的事实**与**仍然存在的差距**。职责边界见 [跨平台边界与共用 Rust 核心](cross-platform.md)。

## 已落地

- **Windows 主投屏 GPU 直出**：解码输出经 `ID3D11VideoProcessor` 缩放/转色，直接呈递到归属投屏窗口的穿透覆盖窗口 DXGI 交换链；不再每帧 CPU 回读、BGRA 转换与 GPUI 纹理上传。覆盖窗口、颜色矩阵或 GPU 路径不可用时保留 CPU 回退；手机相机预览仍走 `RenderImage`。
- **减少无效工作**：Windows 解码线程在已有更新访问单元排队时跳过旧画面的昂贵转换，只解码必须的解码帧；GPU 与相机预览的像素转换仍按窗口物理像素需求选择下采样。
- **媒体结束后回收资源**：投屏/相机窗口关闭时释放 D3D11 视频缓存并请求 DXGI 回收驱动缓存；最后一个媒体窗口结束、面板关闭及应用启动完成后，在没有可见面板/快传小窗且无活动媒体时回收空闲工作集（`SetProcessWorkingSetSize`），短暂延迟后检查是否已恢复活动，避免吞掉新会话。
- **已下沉到共享 Rust 的规则**：并发单播探测（`mc-daemon::native_send::probe_peers_batch`）、文件夹递归展开与系统元数据过滤（`expand_send_paths`）、`peers.json` 规范化/写入、同账号 `AccountPair` 发起方状态机（`mesh_initiator`）、剪贴板连接/退避/媒体互斥（`mc-core::clipboard`）、通知订阅/过滤/验证码提取（`mc-core::notification`）、投屏视口/密度策略（`mc-core::mirror`）、设备身份类型（`mc-proto::platform`）、跨端拖拽/协同发流协议（`mc-mirror`、`mc-proto`、`mc-daemon`）。
- **投屏音量**由 [`PlaybackVolume`](../crates/mc-mirror/src/audio.rs) 处理静音与原音量恢复。Windows 窗口负责滑块、滚轮和界面状态持久化，未改变 macOS 的音量控制入口。
- **本地检查**由 [`gate.ps1`](../gate.ps1) 覆盖主工作区和 Windows 客户端的格式、Clippy 与测试。`mc-daemon` 的 Release 构建和 [结构检查](../scripts/check-structure.sh) 需另行运行。

## 仍然存在

| 优先级 | 事项 | 当前情况 |
| --- | --- | --- |
| P0 | 镜像/相机窗口 ticker 生命周期 | `mirror/view.rs` 与 `camera/view.rs` 的轮询任务仍忽略 `this.update(...)` 失败并继续循环；窗口销毁后可能残留定时唤醒，尚无对应的创建/销毁回归测试 |
| P1 | 更新检查共用 | macOS 的 `UpdateChecker.swift` 与 Windows 的 `src/update.rs` 各有一套版本比较、响应解析与状态映射，尚未提取到 `mc-core::update` |
| P1 | 剪贴板策略唯一实现 | 连接状态机已共用，但 macOS `AppModel` 仍单独维护敏感格式名单并在 Swift 侧过滤；Windows 剪贴板轮询仍每 300ms 读取并计算摘要，尚未先用 `GetClipboardSequenceNumber` 短路未变化的内容 |
| P1 | 视频访问单元解析 | `mc-mirror::ts_demux` 已有 Annex-B NAL 拆分，但 Windows 解码器仍有自己的 HEVC SPS VUI/颜色解析，macOS `MirrorVideoParser` 仍为 VideoToolbox 重新组装 AVCC；未形成单一的共享访问单元模块 |
| P2 | Windows 解码输入队列与流控 | 解码线程用无界 `mpsc::channel` 接收访问单元；已通过跳过过期画面输出缓解延迟，但输入队列/内存上界、关键帧恢复与共享流控策略尚未统一 |
| P2 | 音频拥塞策略 | macOS 与 Windows 的音频播放队列在拥塞时的丢弃方向尚未统一，需要先确定低延迟或连续性的优先目标 |
| P2 | 控制循环与 WFD 等待 | 共享镜像控制循环仍采用短超时轮询；事件驱动改造涉及锁、阻塞模式与退出握手，需在本地双端 Socket 和输入延迟基准后再做 |
| P3 | BLE 线索缓存与显示档位规则 | Windows `ble.rs` 与 macOS `BlePeerScanner.swift` 的 TTL/排序策略、macOS `MirrorDisplayPreference.swift` 与 Rust 的默认档位/步进规则仍有重复，尚未合并 |

## 后续顺序与验收

1. 先修窗口 ticker 生命周期，用 GPUI 测试时钟补“创建/销毁多组窗口后不再有无效轮询”的回归。
2. 评估统一语义后迁移更新检查；将剪贴板敏感格式与防回环收敛为 Rust 单一入口，并为 Windows 增加剪贴板序列号短路。
3. 统一视频访问单元解析与参数集/颜色信息，删除平台侧重复解析；FFI 改动需同步两份 `mc_ffi.h`、Swift 绑定与回归测试。
4. 在 Release 基线上再处理有界队列、关键帧恢复、音频策略、事件驱动唤醒等并发改造；性能结论必须带相同机器/配置的修改前后指标与输入延迟，不以开发构建观感或代码行数作为收益证明。

Windows 侧的具体门禁命令见 [Windows 壳 README](../apps/desktop-gpui/README.md)。当前仓库没有固化一套跨两端可复现的 Release 性能基线；已有优化以功能自动测试和构建通过为正确性门槛，不宣称尚未测量的延迟或吞吐收益。
