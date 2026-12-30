# HyperOS 2 · 开发与维护 / Development

[中文使用说明](README.md) · [English guide](README.en.md)

`hyperos2-compat/` 基于 0.3.1 独立维护。请在此目录执行下面的命令。仓库根目录保留上游默认版本，两版各自使用自己的 Cargo 清单与锁文件。

Run the following commands inside `hyperos2-compat/`. This edition is based on 0.3.1 and has its own manifests and lockfiles. The repository root builds the default upstream version.

## 构建与测试 / Build and test

```powershell
bash scripts/check-structure.sh
cargo fmt --all --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace -- --skip the_real_clipboard_round_trips_and_reads_never_error
.\apps\desktop-gpui\build.ps1 -Test
.\apps\desktop-gpui\build.ps1 -Release
cargo build --locked --release -p mc-daemon
```

测试命令跳过会写入真实系统剪贴板的用例。发布前可在隔离的交互式 Windows 会话中补跑完整测试。Windows 无头测试和本地双端网络测试无法证明手机界面可见性。当前真机反馈见[中文版](README.md)。macOS 和其他手机尚未验收。

The command skips one test that writes to the system clipboard. Use an isolated interactive Windows session for the full suite before publication. Headless and loopback tests do not verify phone UI visibility. See the [English guide](README.en.md) for the observed results. Other phones and macOS have not been verified for this edition.

## 发布附件 / Release asset

在 Windows x64 上运行 [`.\scripts\package-windows.ps1`](scripts/package-windows.ps1)。将生成的 `MiConnectLite-hyperOS2_Windows.exe` 作为独立附件发布，并把 `.sha256` 文件中的一行加入同一版本的 `SHA256SUMS.txt`。保留原有的各平台校验条目。请核对两个 Cargo 清单和发布标签的版本，避免重复提示更新。

On Windows x64, run [`.\scripts\package-windows.ps1`](scripts/package-windows.ps1). Publish `MiConnectLite-hyperOS2_Windows.exe` alongside the standard archives and include its checksum line in the release's `SHA256SUMS.txt`. Keep the existing entries. Check both Cargo manifests against the tag to prevent repeated update prompts.

## 后续维护 / Maintenance

上游更新时，先在单独分支审阅差异，再把需要的修复移入兼容目录。单独更新和验证该目录的依赖锁文件。复测双向互传、剪贴板、投屏、独立应用、接力和融合设备中心，再决定是否发布。两套程序使用同一系统剪贴板，请分开运行。

Review upstream changes separately and port selected fixes into the compatibility tree. Update its lockfiles independently. Retest both transfer directions, clipboard sync, mirroring, standalone apps, handoff and Fusion Device Center before any release. Run one desktop client at a time because both use the system clipboard.
