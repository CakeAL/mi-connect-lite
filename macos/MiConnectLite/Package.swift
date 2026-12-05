// swift-tools-version: 6.0

import Foundation
import PackageDescription

let packageDir = URL(fileURLWithPath: #filePath).deletingLastPathComponent()
let repoRoot = packageDir.deletingLastPathComponent().deletingLastPathComponent()
let rustReleaseDir = repoRoot.appendingPathComponent("target/release").path
let rustDebugDir = repoRoot.appendingPathComponent("target/debug").path
let rustLibDir = FileManager.default.fileExists(atPath: rustReleaseDir + "/libmc_ffi.a")
    ? rustReleaseDir
    : rustDebugDir

let package = Package(
    name: "MiConnectLite",
    platforms: [
        .macOS(.v14),
    ],
    products: [
        .library(name: "MiConnectCore", targets: ["MiConnectCore"]),
        .executable(name: "MiConnectLite", targets: ["MiConnectLite"]),
    ],
    targets: [
        .target(
            name: "CMiConnectFFI",
            path: "Sources/CMiConnectFFI",
            publicHeadersPath: "include"
        ),
        .target(
            name: "MiConnectCore",
            dependencies: ["CMiConnectFFI"],
            path: "Sources/MiConnectCore",
            linkerSettings: [
                .unsafeFlags(["-L\(rustLibDir)", "-lmc_ffi"]),
                .linkedLibrary("resolv"),
                .linkedFramework("Security"),
                .linkedFramework("CoreFoundation"),
                .linkedFramework("SystemConfiguration"),
                .linkedFramework("AppKit"),
                .linkedFramework("CoreImage"),
                .linkedFramework("UserNotifications"),
            ]
        ),
        .executableTarget(
            name: "MiConnectLite",
            dependencies: ["MiConnectCore"],
            path: "Sources/MiConnectLite"
        ),
        .testTarget(
            name: "MiConnectLiteTests",
            dependencies: ["MiConnectCore"],
            path: "Tests/MiConnectLiteTests"
        ),
    ]
)
