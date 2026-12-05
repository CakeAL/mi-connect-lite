#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
APP_NAME="MiConnectLite"
APP_BUNDLE="${ROOT_DIR}/target/macos/${APP_NAME}.app"
STALE_BUNDLE="${ROOT_DIR}/target/macos/MiConnectBar.app"
CONTENTS_DIR="${APP_BUNDLE}/Contents"
MACOS_DIR="${CONTENTS_DIR}/MacOS"
RESOURCES_DIR="${CONTENTS_DIR}/Resources"

# Keep C header synchronized between crates/mc-ffi and SwiftPM CMiConnectFFI.
cp "${ROOT_DIR}/crates/mc-ffi/include/mc_ffi.h" \
   "${ROOT_DIR}/macos/MiConnectLite/Sources/CMiConnectFFI/include/mc_ffi.h"

echo "==> Building Rust static library (mc-ffi release)..."
cargo build --release --locked -p mc-ffi --manifest-path "${ROOT_DIR}/Cargo.toml"

echo "==> Building Swift menu bar app (${APP_NAME} release)..."
swift build -c release --package-path "${ROOT_DIR}/macos/MiConnectLite"

BIN_DIR="$(swift build -c release --package-path "${ROOT_DIR}/macos/MiConnectLite" --show-bin-path)"
SWIFT_BIN="${BIN_DIR}/${APP_NAME}"
if [[ ! -x "${SWIFT_BIN}" ]]; then
    echo "error: built binary not found at ${SWIFT_BIN}" >&2
    exit 1
fi

echo "==> Assembling ${APP_BUNDLE}..."
rm -rf "${APP_BUNDLE}" "${STALE_BUNDLE}"
mkdir -p "${MACOS_DIR}" "${RESOURCES_DIR}"
cp "${SWIFT_BIN}" "${MACOS_DIR}/${APP_NAME}"
strip -x "${MACOS_DIR}/${APP_NAME}" || true

ICONSET_DIR="${ROOT_DIR}/target/macos/AppIcon.iconset"
rm -rf "${ICONSET_DIR}"
echo "==> Generating AppIcon.icns..."
swift "${ROOT_DIR}/scripts/generate-app-icon.swift" "${ICONSET_DIR}"
iconutil -c icns "${ICONSET_DIR}" -o "${RESOURCES_DIR}/AppIcon.icns"
rm -rf "${ICONSET_DIR}"

cat > "${CONTENTS_DIR}/Info.plist" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleDevelopmentRegion</key>
    <string>zh_CN</string>
    <key>CFBundleExecutable</key>
    <string>MiConnectLite</string>
    <key>CFBundleIconFile</key>
    <string>AppIcon</string>
    <key>CFBundleIdentifier</key>
    <string>dev.mcl.MiConnectLite</string>
    <key>CFBundleInfoDictionaryVersion</key>
    <string>6.0</string>
    <key>CFBundleName</key>
    <string>MiConnectLite</string>
    <key>CFBundleDisplayName</key>
    <string>MiConnectLite</string>
    <key>CFBundlePackageType</key>
    <string>APPL</string>
    <key>CFBundleShortVersionString</key>
    <string>0.1.0</string>
    <key>CFBundleVersion</key>
    <string>1</string>
    <key>LSMinimumSystemVersion</key>
    <string>14.0</string>
    <key>LSUIElement</key>
    <true/>
    <key>NSHighResolutionCapable</key>
    <true/>
    <key>NSLocalNetworkUsageDescription</key>
    <string>MiConnectLite 需要本地网络权限以通过 mDNS 发现同一局域网内的小米手机并传输文件与剪贴板。</string>
    <key>NSBonjourServices</key>
    <array>
        <string>_lyra-mdns._udp</string>
    </array>
</dict>
</plist>
PLIST

echo "==> Ad-hoc signing ${APP_BUNDLE}..."
codesign --force --deep --sign - "${APP_BUNDLE}"

echo "==> Built ${APP_BUNDLE}"
echo "    Launch with: open \"${APP_BUNDLE}\""
