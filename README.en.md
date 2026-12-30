# mi-connect-lite

[简体中文](README.md) · **English** · [Downloads](#downloads) · [Build from source](#build-from-source) · [Documentation](#documentation)

MiConnectLite connects a Mac or Windows PC to a HyperOS phone over the local network. Its Rust implementation of HyperConnect / Lyra supports file sharing, clipboard sync, notifications and interactive screen mirroring. It uses the services built into the phone. No companion app or Electron runtime is required.

> **Using HyperOS 2 on Windows?** See the [HyperOS 2 Compatibility Edition](hyperos2-compat/README.en.md) or go directly to [MacBook compatibility mode](hyperos2-compat/README.en.md#macbook-compatibility-mode). The edition has its own Windows build, settings and [device test results](hyperos2-compat/README.en.md#compatibility).

This is an independent, unofficial project. Xiaomi and the respective trademark owners have no affiliation with or sponsorship of this project.

![MiConnectLite desktop interface](pic/展示.jpg)

## Features

### Sharing and sign-in

- Find nearby devices over mDNS with Bluetooth Low Energy assistance. Pin a phone, enter an address manually or reconnect using a cached device. The client refreshes addresses when they change and filters virtual adapters.
- By default, discovery is restricted to your own devices. Sign in to the same Xiaomi account by scanning a QR code to obtain a device certificate. You can also turn off account mode and confirm incoming transfers on the phone. To share with other Xiaomi devices on the LAN, enable **允许所有人发现** under **设置 → 设备与隐私**.
- Send files and folders in either direction, change the destination folder while the receiver is running, review transfer history or require approval before a file is saved. Two computers running MiConnectLite can also exchange files.
- Drag files onto the panel or the drop target at the top of the Mac screen or the lower-right corner of Windows. With up to three devices, drop directly onto a device card. With four or more, choose a device above the shared drop area.
- Choose from six computer identities. The defaults are Windows laptop (type 21) on Windows and MacBook (type 14) on macOS. The phone uses the device type to label the share card. See [device names and icons](docs/mishare-device-identity.md).

![File sharing between two computers](pic/pc-to-pc-transfer.jpg)

### Clipboard and notifications

- Sync short text in both directions, up to 3,072 bytes. The clipboard bridge filters sensitive items, prevents feedback loops and reconnects automatically.
- Choose in-app notifications, system notifications or no notifications. The in-app center groups file receipts, shows transfer progress and speed, and lets you locate received files. Filter history by category and configure sound, duration and approval prompts.
- Select the phone apps whose lock-screen notifications you want to receive. You can enable automatic copying of SMS verification codes and open a notification's app in a separate window.

### Screen mirroring and app handoff

Mirror the full screen, open a recent app in its own window or continue a task from the phone. You can keep a window on top, adjust volume, resize an app window and use tablet mode.

Control the phone with clicks, right-click to go back, the scroll wheel, trackpad gestures, keyboard input or the navigation bar. Drag photos or files into the mirrored screen or an app window. Supported devices can use Touch ID or Windows Hello for unlocking. On Windows, navigation sits below the picture and the volume and pin controls are on the right. See the [mirroring controls](docs/windows-port.md#投屏操作).

<details>
<summary>Standalone app in tablet mode</summary>

![Standalone app in tablet mode](pic/独立窗口平板模式.jpeg)

</details>

### Phone camera

Preview either camera, switch lenses, mirror or rotate the picture and crop to 16:9 or 9:16. Both clients can serve a local HTTP MPEG-TS stream for OBS. macOS also supports direct output to OBS Virtual Camera. Availability depends on the phone and firmware. For the Windows compatibility edition, see its [known limitations](hyperos2-compat/README.en.md#known-limitations).

<details>
<summary>Streaming a phone camera to OBS</summary>

![Phone camera output in OBS](pic/手机相机推流obs.jpeg)

</details>

### Desktop integration

- **macOS** uses Rust and SwiftUI with a menu bar app, Dock controls, launch at login and Liquid Glass on macOS 26 or later.
- **Windows** uses Rust and GPUI with a tray app, light and dark themes, DPI scaling, launch at login, WinRT notifications, a drop target and HEVC decoder detection.
- Both clients offer update checks, logs, a configurable broadcast name and controls for the background service. The `mcl` CLI covers sign-in, certificate management, transfers, clipboard sync and mirroring diagnostics.

### Resource use

These are approximate measurements from earlier builds. They vary with the device, active connections and open windows.

| Metric | Windows x64 | macOS on Apple Silicon | Official Xiaomi app on macOS |
| --- | ---: | ---: | ---: |
| Application size | 23 MB | 12.4 MB | 617.2 MB |
| Idle memory with mirroring closed | 30 MB | 22 MB | 600 MB |

Windows memory is the process working set, including shared pages. The macOS figures use `du -sk` for size and `top` or `vmmap --summary` for physical memory. The official app's memory figure is an estimate across Electron processes. Sampling conditions differed. See [performance notes](docs/refactoring-plan.md).

<details>
<summary>Windows 11 panels with sample data</summary>

| Sharing | Settings |
| --- | --- |
| <img src="pic/windows-share.png" alt="Sharing panel" width="280"> | <img src="pic/windows-settings.png" alt="Settings panel" width="280"> |
| **Clipboard** | **Account** |
| <img src="pic/windows-clipboard.png" alt="Clipboard panel" width="280"> | <img src="pic/windows-account.png" alt="Account panel" width="280"> |

</details>

## Downloads

Open the [latest stable release](https://github.com/CakeAL/mi-connect-lite/releases/latest) and select the asset for your OS, CPU and edition. See the [changelog](CHANGELOG.md) for version details.

| System | Architecture | Release asset |
| --- | --- | --- |
| macOS 14+ | Apple Silicon | `MiConnectLite-<version>-macos-arm64.zip` |
| macOS 14+ | Intel | `MiConnectLite-<version>-macos-x86_64.zip` |
| Windows 11 | x64 | `MiConnectLite-<version>-windows-x86_64.zip` |
| Windows 11 | ARM64, experimental | `MiConnectLite-<version>-windows-arm64.zip` |
| [HyperOS 2 Compatibility Edition](hyperos2-compat/README.en.md) | Windows 11 x64 | `MiConnectLite-hyperOS2_Windows.exe` when included in the release |

Verify the file against `SHA256SUMS.txt` from the same release. If a release does not include the HyperOS 2 executable, follow the [separate build instructions](hyperos2-compat/README.en.md#building-from-source).

## Build from source

Use stable Rust. Run the following commands from the repository root for the default edition. For HyperOS 2 on Windows, work in [`hyperos2-compat/`](hyperos2-compat/README.en.md#building-from-source).

### macOS

The app targets macOS 14 or later. Release builds use macOS 27 with Xcode 27 for Apple Silicon and macOS 26 with Xcode 26 for Intel.

```sh
./scripts/build-macos-app.sh
open target/macos/MiConnectLite.app
```

Allow Local Network and Bluetooth access on first launch. System-wide three-finger gestures also require Accessibility and Input Monitoring. To select a CPU, use `--arch arm64` or `--arch x86_64`. See [build options](AGENTS.md).

### Windows 11

Install the Rust MSVC toolchain, the Desktop development with C++ workload in Visual Studio Build Tools, and CMake. Install NASM for an x64 release or Clang/LLVM for ARM64. If the target executable is running, finish transfers and quit it from the tray before rebuilding.

```powershell
powershell -ExecutionPolicy Bypass -File apps\desktop-gpui\build.ps1 -Release
```

Run `C:\mcl-target\release\MiConnectLite.exe` and click its tray icon. See the [Windows setup guide](docs/windows-port.md#首次使用) and [developer guide](apps/desktop-gpui/README.md).

### CLI, testing and releases

```sh
cargo build --release --locked -p mc-daemon
bash scripts/check-structure.sh
```

The [Windows checks](apps/desktop-gpui/README.md#测试与门禁) cover the Rust workspace and GPUI shell. The structure script checks each edition's lint counts and FFI headers separately. Run Swift tests on a Mac.

The [release workflow](.github/workflows/release.yml) publishes tagged `v*` builds with notes from the [changelog](CHANGELOG.md). Manual runs produce workflow artifacts. Run the full test suite locally before tagging.

## Documentation

- [HyperOS 2 guide](hyperos2-compat/README.en.md) · [MacBook compatibility mode](hyperos2-compat/README.en.md#macbook-compatibility-mode) · [Maintenance and verification](hyperos2-compat/INTEGRATION.md)
- [macOS features](docs/macos-features.md) · [Windows guide](docs/windows-port.md) · [Windows development](apps/desktop-gpui/README.md)
- [Cross-platform responsibilities](docs/cross-platform.md) · [Performance and refactoring](docs/refactoring-plan.md)
- [Mi Share device identities](docs/mishare-device-identity.md) · [Wi-Fi Direct research](docs/wifi-direct-p2p.md)
- [Contributor guide](AGENTS.md) · [Changelog](CHANGELOG.md)

Most technical references are in Chinese.

## Known limitations

- The default edition syncs short text. On-demand retrieval of long text and images is incomplete. Clipboard sync outside mirroring needs further testing on some HyperOS 3 phones, including Xiaomi 13.
- Windows ARM64 packages have been built but still need end-to-end hardware testing.
- Quit the official Xiaomi connectivity app before starting MiConnectLite or `mcl native-*` to avoid conflicting discovery and listening ports.
- Windows needs a Media Foundation HEVC decoder for HEVC mirroring and camera streams. If it is missing, the client can open the relevant Microsoft Store page.
- Windows provides the local HTTP stream for OBS. Direct virtual-camera output is available on macOS. Windows lacks driverless system-wide three-finger gesture capture. Drag detection depends on the source application. See [platform differences](docs/windows-port.md).

## License and legal notice

[MIT license](LICENSE) · [Original notice in Chinese](README.md#legal-notice)

By downloading, building, distributing or using the source or binaries, you acknowledge the project's terms and notices.

1. **Affiliation and trademarks.** MiConnectLite is an independent third-party project. Xiaomi, HyperOS, MIUI, Mi Share, Lyra and related names belong to their respective owners and identify interoperability targets. The project implements interoperability in Rust and Swift without bundling vendor binaries, proprietary libraries, official keys or original vendor code.
2. **Authorized use.** Use the software on devices you own or have explicit permission to operate. Unauthorized access, bypassing device safeguards, impersonating an official client, abusive automation and violations of applicable laws or service terms are prohibited.
3. **Accounts and privacy.** QR sign-in contacts Xiaomi's Passport and cloud services directly. The default edition stores credentials, certificates and keys under `%APPDATA%\mcl\` on Windows and `~/.config/mcl/` on macOS and Unix. Unix credential files use mode `0600`. The [HyperOS 2 edition](hyperos2-compat/README.en.md#maintenance) keeps separate Windows settings. Discovery and transfers use local connections without a third-party cloud relay. Third-party sign-in may trigger account restrictions, authentication failures or service compatibility issues. Users assume these risks.
4. **Warranty and liability.** The software is provided as is, without express or implied warranties, including merchantability, suitability, continued availability or non-infringement. Protocol and OS changes can disrupt functionality. To the extent permitted by law, authors and contributors disclaim liability for damage, data loss, account issues and interrupted service.
5. **Rights holders.** Please [open an issue](https://github.com/CakeAL/mi-connect-lite/issues) or use the maintainer's public contact details to report concerns. The maintainers will review the report and remove affected content where appropriate.
