import AppKit
import Darwin
import Foundation
import MiConnectCore
import MiConnectMirrorKit

private struct MirrorLaunchArgs {
    let target: String?
    let deviceName: String
    let peerLabel: String
    let useAccount: Bool
    let launchCamera: Bool
    let cameraId: UInt32?

    static func parse(_ args: [String]) -> MirrorLaunchArgs {
        var target: String?
        var deviceName = Host.current().localizedName ?? "MacBook"
        var peerLabel = "小米设备"
        var useAccount = true
        var launchCamera = false
        var cameraId: UInt32?

        var idx = 1
        while idx < args.count {
            switch args[idx] {
            case "--target" where idx + 1 < args.count:
                target = args[idx + 1]
                idx += 2
            case "--name" where idx + 1 < args.count:
                deviceName = args[idx + 1]
                idx += 2
            case "--label" where idx + 1 < args.count:
                peerLabel = args[idx + 1]
                idx += 2
            case "--camera" where idx + 1 < args.count:
                launchCamera = true
                let raw = args[idx + 1]
                cameraId = raw == "auto" ? nil : UInt32(raw)
                idx += 2
            case "--no-account":
                useAccount = false
                idx += 1
            default:
                idx += 1
            }
        }
        return MirrorLaunchArgs(
            target: target,
            deviceName: deviceName,
            peerLabel: peerLabel,
            useAccount: useAccount,
            launchCamera: launchCamera,
            cameraId: cameraId
        )
    }
}

@main
@MainActor
final class MirrorAppDelegate: NSObject, NSApplicationDelegate {
    private var controller: MirrorWindowController?
    private var cameraController: CameraWindowController?
    private var signalSources: [DispatchSourceSignal] = []
    private var awaitingTerminateReply = false

    static func main() {
        let app = NSApplication.shared
        let delegate = MirrorAppDelegate()
        app.delegate = delegate
        app.run()
    }

    func applicationDidFinishLaunching(_ notification: Notification) {
        redirectLogsIfBundled()
        NSApp.setActivationPolicy(.accessory)
        installMainMenu()
        installSignalHandlers()
        DistributedNotificationCenter.default().addObserver(
            self,
            selector: #selector(gesturePreferenceDidChange(_:)),
            name: MirrorGesturePreference.didChange,
            object: Bundle.main.bundleIdentifier,
            suspensionBehavior: .deliverImmediately
        )

        let parsed = MirrorLaunchArgs.parse(CommandLine.arguments)
        let onSessionClosed: () -> Void = { [weak self] in
            if self?.awaitingTerminateReply == true {
                self?.awaitingTerminateReply = false
                NSApp.reply(toApplicationShouldTerminate: true)
            } else {
                NSApp.terminate(nil)
            }
        }
        if parsed.launchCamera {
            installMainMenu(quitTitle: "退出手机相机")
            let camController = CameraWindowController(peerLabel: parsed.peerLabel, onClosed: onSessionClosed)
            self.cameraController = camController
            camController.start(
                options: MirrorStartOptions(
                    target: parsed.target,
                    deviceName: parsed.deviceName,
                    useAccount: parsed.useAccount
                ),
                cameraId: parsed.cameraId
            )
            return
        }

        let windowController = MirrorWindowController(peerLabel: parsed.peerLabel, onClose: onSessionClosed)
        self.controller = windowController
        var initialAction = MirrorAction.desktop
        if let index = CommandLine.arguments.firstIndex(of: "--actions"),
           CommandLine.arguments.indices.contains(index + 1),
           let raw = UInt8(CommandLine.arguments[index + 1]),
           let action = MirrorAction(rawValue: raw) {
            initialAction = action
            FileHandle.standardInput.readabilityHandler = { [weak self] handle in
                let bytes = handle.availableData
                if bytes.isEmpty {
                    handle.readabilityHandler = nil
                    return
                }
                Task { @MainActor in
                    for action in bytes.compactMap(MirrorAction.init(rawValue:)) {
                        self?.controller?.performDeviceAction(action)
                    }
                }
            }
        }
        windowController.start(
            options: MirrorStartOptions(
                target: parsed.target,
                deviceName: parsed.deviceName,
                useAccount: parsed.useAccount
            ), initialAction: initialAction
        )
    }

    private func installMainMenu(quitTitle: String = "退出妙享桌面") {
        let mainMenu = NSMenu()
        let appItem = NSMenuItem()
        let appMenu = NSMenu()
        appMenu.addItem(withTitle: quitTitle, action: #selector(NSApplication.terminate(_:)), keyEquivalent: "q")
        appItem.submenu = appMenu
        mainMenu.addItem(appItem)
        NSApp.mainMenu = mainMenu
    }

    func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool {
        false
    }

    func applicationDidBecomeActive(_ notification: Notification) {
        controller?.refreshWindowGestures()
    }

    func applicationDidResignActive(_ notification: Notification) {
        controller?.refreshWindowGestures()
    }

    @objc private func gesturePreferenceDidChange(_ notification: Notification) {
        controller?.refreshWindowGestures()
    }

    func applicationShouldTerminate(_ sender: NSApplication) -> NSApplication.TerminateReply {
        if let cameraController, cameraController.hasPendingTeardown {
            awaitingTerminateReply = true
            cameraController.close()
            return .terminateLater
        }
        guard let controller, controller.hasPendingTeardown else {
            return .terminateNow
        }
        awaitingTerminateReply = true
        controller.close()
        return .terminateLater
    }

    private func installSignalHandlers() {
        for sig in [SIGINT, SIGTERM] {
            signal(sig, SIG_IGN)
            let source = DispatchSource.makeSignalSource(signal: sig, queue: .main)
            source.setEventHandler { [weak self] in
                self?.cameraController?.close()
                self?.controller?.close()
            }
            source.resume()
            signalSources.append(source)
        }
    }

    private func redirectLogsIfBundled() {
        let exePath = Bundle.main.executablePath ?? CommandLine.arguments.first ?? ""
        guard exePath.contains(".app/") else { return }
        let logDir = FileManager.default.homeDirectoryForCurrentUser
            .appendingPathComponent("Library/Logs/mcl")
        try? FileManager.default.createDirectory(at: logDir, withIntermediateDirectories: true)
        let logURL = logDir.appendingPathComponent("miconnectlite.log")
        logURL.path.withCString { cPath in
            _ = freopen(cPath, "a", stdout)
            _ = freopen(cPath, "a", stderr)
            setlinebuf(stdout)
            setlinebuf(stderr)
        }
    }
}
