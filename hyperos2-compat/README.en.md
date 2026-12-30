# MiConnectLite — HyperOS 2 Compatibility Edition

[简体中文](README.md) · **English** · [Back to the main project](../README.en.md) · [MIT license](LICENSE)

**v0.3.1 · Windows x64** · [Getting started](#getting-started) · [MacBook compatibility mode](#macbook-compatibility-mode) · [Test results](#compatibility) · [Known limitations](#known-limitations) · [Build](#building-from-source)

This unofficial Windows edition is based on [CakeAL/mi-connect-lite](https://github.com/CakeAL/mi-connect-lite) 0.3.1. It connects directly to Xiaomi's built-in sharing and interconnect services. No companion app is required on the phone. The desktop interface is in Chinese. This project is independent of Xiaomi.

## Changes in v0.3.1

- Mirroring prefers TCP and can reconnect or fall back to UDP. DirectComposition renders the video, and the main window preserves the phone’s aspect ratio during resizing.
- Improved touch input and drag-and-drop from third-party file managers. The edition retains its HyperOS 2 sharing, clipboard, standalone app and handoff adaptations.
- The Windows x64 updater requires `MiConnectLite-hyperOS2_Windows.exe` and `SHA256SUMS.txt` from the same upstream release. If the dedicated asset is missing, the current edition stays installed.

## Compatibility

These results are from v0.3.1 on a **REDMI Turbo 4 Pro running HyperOS 2.0.216.0.VOLCNXM**. Other devices and OS versions may behave differently.

| Feature | Test results and usage |
| --- | --- |
| Two-way file and photo sharing | Transfers succeeded in both directions. Sending from the phone can still stall or fail after the PC appears in the share sheet. |
| Cross-device clipboard | Copy and paste text in either direction. |
| Screen mirroring | View and control the phone from the PC. |
| Standalone apps | Select **独立应用** on the paired phone’s device card. The shortcut list remains usable if the recent apps query returns 15021. |
| App handoff | Continue using a phone app on the PC with the full window visible. |

### Known limitations

- **The PC still does not appear in Fusion Device Center (融合设备中心).** Use Mi Share for transfers or start mirroring from the PC. If the share sheet also omits the PC, see [MacBook compatibility mode](#macbook-compatibility-mode).
- For intermittent transfers from the phone, try closing any mirroring or handoff session, wait for clipboard sync to reconnect and reopen the share sheet. The cause has not been isolated.
- The phone rejected the 720p camera preview configuration (-10087). Phone notification sync still needs verification. File receipts have a separate notification setting.
- Ctrl+C inside mirrored apps and copying images have not been verified individually.

## Getting started

1. On Windows 11 x64, look for `MiConnectLite-hyperOS2_Windows.exe` under [Releases](https://github.com/CakeAL/mi-connect-lite/releases). If the asset is missing, [build from source](#building-from-source). Save the executable in a permanent folder. Exit other copies from the system tray. Run the compatibility edition and click its tray icon to open the panel. Closing the panel leaves the service running. Choose **退出** in the tray to quit. The command-line tool `mcl-windows.exe` is optional.
2. Connect both devices to the same trusted LAN and enable Wi-Fi and Bluetooth. On the phone, turn on Device interconnect (设备互联), Mi Share (小米互传) and the cross-device clipboard (跨设备剪贴板). Enable mirroring (妙享桌面) and app handoff (应用接力) as needed. Keep sharing restricted to devices on the same account (仅同账号设备).
3. Existing installations can reuse their settings. On a new installation, open **账号 → 扫码登录**, sign in with the same Xiaomi account used on the phone and approve the prompts on the phone. Keep same-account sharing enabled on the PC.
4. Send a small file from the PC. Send it back from Gallery or File Manager using **Share → Mi Share**. Check `%USERPROFILE%\Downloads\MiConnectWindows` on the PC. Copy a short, non-sensitive text sample in each direction using Notes and Notepad.

## MacBook compatibility mode

Try this option if Gallery or File Manager omits the PC from the share sheet. It runs on Windows. You do not need a physical Mac.

**Requirements** · Sign in to this edition as a Windows laptop (type 21). The original client must already have a MacBook identity (type 14) for the same Xiaomi account under the same Windows user.

1. Finish transfers, close the mirroring and camera windows, and quit the original client from the tray.
2. In this edition, enable **Settings → Devices & privacy → MacBook compatibility mode** (设置 → 设备与隐私 → MacBook 兼容互传). Keep Mi Share restricted to the same account.
3. Reopen **Share → Mi Share** in Gallery or File Manager. Select **My MacBook** (我的 MacBook) and send a small file back to the PC.
4. Turn the option off to return to the Windows identity for all services.

- This option is off by default. When enabled, sharing and the clipboard read the existing type 14 identity. Media sessions keep using type 21. Only one file receiver runs.
- Extracting this package on a new PC does not provision the original identity. If either identity is missing or the accounts differ, turn the option off. Never transfer certificates or private keys from another PC. The separate device-type selector (手机端设备标识) changes the primary identity and can request a new certificate.
- Leaving the device name (本机名称) blank uses the computer name. After same-account authentication, outgoing photo and file requests use the current Windows username as the sender label when available. The phone controls how it displays this label and may retain “My MacBook” on the device card.

## Maintenance

- Settings live in `%APPDATA%\mcl-windows`. The original client stores its identity in `%APPDATA%\mcl`. Logs are in `%LOCALAPPDATA%\MiConnectLiteWindows\miconnectlite.log`. When reporting an issue, include the time and direction of the operation. Remove account details, device IDs and personal content.
- Check network isolation, account settings and duplicate clients if discovery fails. Defaults are UDP 5353 for discovery and UDP 60564 for the receiver. Keep the firewall and same-account restrictions enabled.
- If `VCRUNTIME140.dll` is missing, install Microsoft's [Visual C++ x64 runtime](https://learn.microsoft.com/cpp/windows/latest-supported-vc-redist). Windows N requires the corresponding media components.
- This local build is unsigned. Verify the executable against the accompanying SHA-256 manifest. Settings control automatic checks and background downloads. Updates require verification and a restart. To roll back manually, exit from the tray and restore both previous executables. Keep your settings and certificates in place.

## Building from source

The source archive contains no compiled executables. Start in the edition directory (`hyperos2-compat` in the repository). Install stable Rust for MSVC, Visual Studio C++ Build Tools, the Windows SDK, CMake and NASM. Run in PowerShell.

```powershell
.\apps\desktop-gpui\build.ps1 -Test
.\apps\desktop-gpui\build.ps1 -Release
cargo build --locked --release -p mc-daemon
```

The default outputs are `C:\mcl-windows-target\release\MiConnectLite.exe` and `target\release\mcl.exe`. To package the desktop app, run [`.\scripts\package-windows.ps1`](scripts/package-windows.ps1) in place of the desktop release command above. It creates `dist\MiConnectLite-hyperOS2_Windows.exe` and its `.sha256` sidecar. This edition has its own manifests and lockfiles. See [maintenance and validation](INTEGRATION.md) and [test notes and troubleshooting in Chinese](docs/hyperos2-windows.md).
