#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
APP_NAME="MiConnectLite"
BUNDLE_ID="com.cakeal.miconnectlite"
APP_VERSION="0.3.1"
BUILD_CONFIGURATION="release"
OUT_DIR=""
SDK_PATH=""

raw_host_arch="$(uname -m)"
case "${raw_host_arch}" in
    arm64|aarch64)
        TARGET_ARCH="arm64"
        ;;
    x86_64)
        TARGET_ARCH="x86_64"
        ;;
    *)
        echo "error: unsupported host architecture: ${raw_host_arch}" >&2
        exit 1
        ;;
esac

while [[ $# -gt 0 ]]; do
    case "$1" in
        --arch)
            if [[ $# -lt 2 ]]; then
                echo "error: --arch requires a value (arm64 or x86_64)" >&2
                exit 1
            fi
            case "$2" in
                arm64|aarch64)
                    TARGET_ARCH="arm64"
                    ;;
                x86_64)
                    TARGET_ARCH="x86_64"
                    ;;
                *)
                    echo "error: unsupported --arch '$2' (expected arm64 or x86_64)" >&2
                    exit 1
                    ;;
            esac
            shift 2
            ;;
        --version)
            if [[ $# -lt 2 ]]; then
                echo "error: --version requires a value" >&2
                exit 1
            fi
            APP_VERSION="${2#v}"
            APP_VERSION="${APP_VERSION#V}"
            shift 2
            ;;
        --out-dir)
            if [[ $# -lt 2 ]]; then
                echo "error: --out-dir requires a value" >&2
                exit 1
            fi
            OUT_DIR="$2"
            shift 2
            ;;
        --debug)
            BUILD_CONFIGURATION="debug"
            shift
            ;;
        --sdk)
            if [[ $# -lt 2 ]]; then
                echo "error: --sdk requires a path to a macOS SDK" >&2
                exit 1
            fi
            SDK_PATH="$2"
            shift 2
            ;;
        -h|--help)
            echo "Usage: $0 [--debug] [--arch arm64|x86_64] [--sdk <path>] [--version 0.3.1] [--out-dir <dir>]"
            exit 0
            ;;
        *)
            echo "error: unknown argument '$1'" >&2
            exit 1
            ;;
    esac
done

if [[ "${TARGET_ARCH}" == "arm64" ]]; then
    RUST_TARGET="aarch64-apple-darwin"
    SDK_MAJOR=27
else
    RUST_TARGET="x86_64-apple-darwin"
    SDK_MAJOR=26
fi

if [[ -z "${SDK_PATH}" ]]; then
    SDK_PATH="$(xcrun --sdk macosx --show-sdk-path)"
else
    SDK_PATH="$(cd "${SDK_PATH}" && pwd)"
fi
SDK_VER="$(/usr/libexec/PlistBuddy -c 'Print :Version' "${SDK_PATH}/SDKSettings.plist")"
SDK_NAME="$(/usr/libexec/PlistBuddy -c 'Print :CanonicalName' "${SDK_PATH}/SDKSettings.plist")"
if [[ "${SDK_VER%%.*}" != "${SDK_MAJOR}" ]]; then
    echo "error: ${TARGET_ARCH} requires macOS SDK ${SDK_MAJOR} (found ${SDK_VER})" >&2
    exit 1
fi
export SDKROOT="${SDK_PATH}"

DISPLAY_NAME="${APP_NAME}"
if [[ "${BUILD_CONFIGURATION}" == "debug" ]]; then
    CARGO_PROFILE="dev"
    OUT_DIR="${OUT_DIR:-${ROOT_DIR}/target/macos/debug}"
    BUNDLE_ID="${BUNDLE_ID}.debug"
    DISPLAY_NAME="${APP_NAME} Debug"
else
    CARGO_PROFILE="release"
    OUT_DIR="${OUT_DIR:-${ROOT_DIR}/target/macos}"
fi

APP_BUNDLE="${OUT_DIR}/${APP_NAME}.app"
STALE_BUNDLE="${ROOT_DIR}/target/macos/MiConnectBar.app"
CONTENTS_DIR="${APP_BUNDLE}/Contents"
MACOS_DIR="${CONTENTS_DIR}/MacOS"
FRAMEWORKS_DIR="${CONTENTS_DIR}/Frameworks"
RESOURCES_DIR="${CONTENTS_DIR}/Resources"

export MACOSX_DEPLOYMENT_TARGET="14.0"

# Keep C header synchronized between crates/mc-ffi and SwiftPM CMiConnectFFI.
cp "${ROOT_DIR}/crates/mc-ffi/include/mc_ffi.h" \
   "${ROOT_DIR}/macos/MiConnectLite/Sources/CMiConnectFFI/include/mc_ffi.h"

echo "==> Building Rust shared library (mc-ffi ${BUILD_CONFIGURATION}, ${RUST_TARGET})..."
cargo build --profile "${CARGO_PROFILE}" --locked --target "${RUST_TARGET}" -p mc-ffi --manifest-path "${ROOT_DIR}/Cargo.toml"

RUST_LIB_DIR="${ROOT_DIR}/target/${RUST_TARGET}/${BUILD_CONFIGURATION}"
RUST_DYLIB="${RUST_LIB_DIR}/libmc_ffi.dylib"
if [[ ! -f "${RUST_DYLIB}" ]]; then
    echo "error: built shared library not found at ${RUST_DYLIB}" >&2
    exit 1
fi
install_name_tool -id "@rpath/libmc_ffi.dylib" "${RUST_DYLIB}"

echo "==> Building Swift menu bar app (${APP_NAME} ${BUILD_CONFIGURATION}, arch=${TARGET_ARCH})..."
# Swift Build in Xcode 27 records the deployment target as the linked SDK.
SWIFT_BUILD=(swift build --build-system native -c "${BUILD_CONFIGURATION}" --arch "${TARGET_ARCH}" --sdk "${SDK_PATH}" --package-path "${ROOT_DIR}/macos/MiConnectLite")
export MC_FFI_LIB_DIR="${RUST_LIB_DIR}"
"${SWIFT_BUILD[@]}"

BIN_DIR="$("${SWIFT_BUILD[@]}" --show-bin-path)"
SWIFT_BIN="${BIN_DIR}/${APP_NAME}"
MIRROR_BIN="${BIN_DIR}/MiConnectMirror"
if [[ ! -x "${SWIFT_BIN}" ]]; then
    echo "error: built binary not found at ${SWIFT_BIN}" >&2
    exit 1
fi
if [[ ! -x "${MIRROR_BIN}" ]]; then
    echo "error: built mirror helper not found at ${MIRROR_BIN}" >&2
    exit 1
fi

echo "==> Assembling ${APP_BUNDLE} (version=${APP_VERSION}, bundle_id=${BUNDLE_ID})..."
rm -rf "${APP_BUNDLE}"
mkdir -p "${MACOS_DIR}" "${FRAMEWORKS_DIR}" "${RESOURCES_DIR}"
cp "${SWIFT_BIN}" "${MACOS_DIR}/${APP_NAME}"
cp "${MIRROR_BIN}" "${MACOS_DIR}/MiConnectMirror"
cp "${RUST_DYLIB}" "${FRAMEWORKS_DIR}/libmc_ffi.dylib"
for executable in "${APP_NAME}" MiConnectMirror; do
    install_name_tool -delete_rpath "${RUST_LIB_DIR}" "${MACOS_DIR}/${executable}" 2>/dev/null || true
done
if [[ "${BUILD_CONFIGURATION}" == "release" ]]; then
    rm -rf "${STALE_BUNDLE}"
    strip -x "${MACOS_DIR}/${APP_NAME}" || true
    strip -x "${MACOS_DIR}/MiConnectMirror" || true
    strip -x "${FRAMEWORKS_DIR}/libmc_ffi.dylib" || true
fi

echo "==> Compiling application icon assets..."
ICON_WORK_DIR="$(mktemp -d)"
trap 'rm -rf "${ICON_WORK_DIR}"' EXIT
swift "${ROOT_DIR}/scripts/generate-app-icon.swift" "${ICON_WORK_DIR}/AppIcons.xcassets"
xcrun actool --compile "${RESOURCES_DIR}" --platform macosx \
    --minimum-deployment-target "${MACOSX_DEPLOYMENT_TARGET}" --app-icon AppIcon \
    --output-partial-info-plist "${ICON_WORK_DIR}/IconInfo.plist" "${ICON_WORK_DIR}/AppIcons.xcassets"
ICON_FILE="$(plutil -extract CFBundleIconFile raw -o - "${ICON_WORK_DIR}/IconInfo.plist")"
ICON_NAME="$(plutil -extract CFBundleIconName raw -o - "${ICON_WORK_DIR}/IconInfo.plist")"

cat > "${CONTENTS_DIR}/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleDevelopmentRegion</key>
    <string>zh_CN</string>
    <key>CFBundleExecutable</key>
    <string>${APP_NAME}</string>
    <key>CFBundleIconFile</key>
    <string>${ICON_FILE}</string>
    <key>CFBundleIconName</key>
    <string>${ICON_NAME}</string>
    <key>CFBundleIdentifier</key>
    <string>${BUNDLE_ID}</string>
    <key>CFBundleInfoDictionaryVersion</key>
    <string>6.0</string>
    <key>CFBundleName</key>
    <string>${APP_NAME}</string>
    <key>CFBundleDisplayName</key>
    <string>${DISPLAY_NAME}</string>
    <key>CFBundlePackageType</key>
    <string>APPL</string>
    <key>CFBundleShortVersionString</key>
    <string>${APP_VERSION}</string>
    <key>CFBundleVersion</key>
    <string>1</string>
    <key>DTPlatformVersion</key>
    <string>${SDK_VER}</string>
    <key>DTSDKName</key>
    <string>${SDK_NAME}</string>
    <key>LSMinimumSystemVersion</key>
    <string>14.0</string>
    <key>LSUIElement</key>
    <true/>
    <key>NSHighResolutionCapable</key>
    <true/>
    <key>NSIsTouchNative</key>
    <true/>
    <key>NSLocalNetworkUsageDescription</key>
    <string>MiConnectLite 需要本地网络权限以通过 mDNS 发现同一局域网内的小米手机并传输文件与剪贴板。</string>
    <key>NSBluetoothAlwaysUsageDescription</key>
    <string>MiConnectLite 需要蓝牙权限以被动扫描附近小米手机的广播信息（仅提取局域网 IP 与端口，不建立蓝牙连接）。</string>
    <key>NSBonjourServices</key>
    <array>
        <string>_lyra-mdns._udp</string>
    </array>
</dict>
</plist>
PLIST

echo "==> Ad-hoc signing ${APP_BUNDLE}..."
codesign --force --deep --sign - "${APP_BUNDLE}"

for executable in "${APP_NAME}" MiConnectMirror; do
    binary="${MACOS_DIR}/${executable}"
    built_arch="$(lipo -archs "${binary}")"
    linked_sdk="$(xcrun vtool -show-build "${binary}" | awk '$1 == "sdk" { print $2; exit }')"
    if [[ "${built_arch}" != "${TARGET_ARCH}" || "${linked_sdk}" != "${SDK_VER}" ]]; then
        echo "error: ${executable} built for ${built_arch} with SDK ${linked_sdk}; expected ${TARGET_ARCH} with SDK ${SDK_VER}" >&2
        exit 1
    fi
done

echo "==> Built ${APP_BUNDLE} (${TARGET_ARCH}, SDK ${SDK_VER}, v${APP_VERSION}, ${BUNDLE_ID})"
echo "    Launch with: open \"${APP_BUNDLE}\""
