import AppKit
import Combine
import Darwin
import MiConnectCore
import SwiftUI

@main
@MainActor
final class AppDelegate: NSObject, NSApplicationDelegate, NSPopoverDelegate {
    private let appModel = AppModel()
    private lazy var dropShelf = DropShelfController(appModel: appModel)
    private var statusItem: NSStatusItem?
    private var popover: NSPopover?
    private var dragMonitor: DragMonitor?
    private var dropOverlay: StatusBarDropOverlayView?
    private var cancellables: Set<AnyCancellable> = []

    static func main() {
        let app = NSApplication.shared
        let delegate = AppDelegate()
        app.delegate = delegate
        app.run()
    }

    func applicationDidFinishLaunching(_ notification: Notification) {
        redirectLogsIfBundled()
        NSApp.setActivationPolicy(.accessory)
        setupStatusItem()
        setupDragMonitor()
        observeStatusIconChanges()
        appModel.bootstrap()
    }

    private func redirectLogsIfBundled() {
        guard Bundle.main.bundleURL.pathExtension == "app" else { return }
        let logDir = FileManager.default.homeDirectoryForCurrentUser
            .appendingPathComponent("Library/Logs/mcl")
        try? FileManager.default.createDirectory(at: logDir, withIntermediateDirectories: true)
        let logURL = logDir.appendingPathComponent("miconnectlite.log")
        if let attrs = try? FileManager.default.attributesOfItem(atPath: logURL.path),
           let size = attrs[.size] as? NSNumber,
           size.int64Value > 2 * 1024 * 1024
        {
            try? Data().write(to: logURL)
        }
        logURL.path.withCString { cPath in
            _ = freopen(cPath, "a", stdout)
            _ = freopen(cPath, "a", stderr)
            setlinebuf(stdout)
            setlinebuf(stderr)
        }
    }

    func applicationWillTerminate(_ notification: Notification) {
        dragMonitor?.stop()
        appModel.shutdown()
    }

    private func setupStatusItem() {
        let item = NSStatusBar.system.statusItem(withLength: NSStatusItem.variableLength)
        if let button = item.button {
            button.image = AppIconFactory.menuBarTemplateImage(
                running: appModel.isServiceRunning,
                transferring: appModel.isSending
            )
            button.toolTip = "MiConnectLite"
            button.target = self
            button.action = #selector(statusItemClicked(_:))
            button.sendAction(on: [.leftMouseUp, .rightMouseUp])

            let overlay = StatusBarDropOverlayView(
                frame: button.bounds,
                onDragEnteredFiles: { [weak self] in
                    self?.showDropShelf()
                },
                onFilesDropped: { [weak self] urls in
                    self?.showDropShelf()
                    self?.dropShelf.handleDroppedFiles(urls)
                }
            )
            overlay.autoresizingMask = [.width, .height]
            button.addSubview(overlay)
            self.dropOverlay = overlay
        }
        self.statusItem = item
    }

    private func observeStatusIconChanges() {
        Publishers.CombineLatest(
            appModel.$serviceStatus.map { $0?.running == true }.removeDuplicates(),
            appModel.$isSending.removeDuplicates()
        )
        .receive(on: RunLoop.main)
        .sink { [weak self] running, sending in
            guard let self, let button = self.statusItem?.button else { return }
            button.image = AppIconFactory.menuBarTemplateImage(
                running: running,
                transferring: sending
            )
        }
        .store(in: &cancellables)
    }

    private func ensurePopover() -> NSPopover {
        if let existing = popover {
            return existing
        }
        let pop = NSPopover()
        pop.contentSize = NSSize(width: 400, height: 560)
        pop.behavior = .transient
        pop.animates = true
        pop.appearance = nil
        pop.delegate = self
        let hosting = NSHostingController(rootView: PopoverRootView(appModel: appModel))
        hosting.view.wantsLayer = true
        hosting.view.layer?.backgroundColor = NSColor.clear.cgColor
        pop.contentViewController = hosting
        self.popover = pop
        return pop
    }

    func popoverDidClose(_ notification: Notification) {
        appModel.isPopoverVisible = false
        popover?.contentViewController = nil
        popover = nil
        DispatchQueue.main.async {
            malloc_zone_pressure_relief(nil, 0)
        }
    }

    private func setupDragMonitor() {
        let monitor = DragMonitor(
            isEnabled: { [weak self] in
                self?.appModel.dragAutoPopupEnabled ?? false
            },
            onFileDragStarted: { [weak self] in
                self?.showDropShelf()
            },
            onMouseUp: { [weak self] in
                self?.dropShelf.notifyMouseUp()
            }
        )
        if appModel.dragAutoPopupEnabled {
            monitor.start()
        }
        appModel.onDragAutoPopupChanged = { [weak monitor] enabled in
            if enabled {
                monitor?.start()
            } else {
                monitor?.stop()
            }
        }
        self.dragMonitor = monitor
    }

    private func showDropShelf() {
        if popover?.isShown == true {
            popover?.performClose(nil)
        }
        let anchorRect: NSRect?
        if let button = statusItem?.button, let window = button.window {
            let inWindow = button.convert(button.bounds, to: nil)
            anchorRect = window.convertToScreen(inWindow)
        } else {
            anchorRect = nil
        }
        dropShelf.showForIncomingDrag(anchorScreenRect: anchorRect)
    }

    @objc
    private func statusItemClicked(_ sender: AnyObject?) {
        guard let event = NSApp.currentEvent else {
            togglePopover()
            return
        }
        if event.type == .rightMouseUp {
            showContextMenu()
        } else {
            togglePopover()
        }
    }

    private func togglePopover() {
        guard let button = statusItem?.button else { return }
        if let popover, popover.isShown {
            popover.performClose(nil)
        } else {
            let pop = ensurePopover()
            dropShelf.hideImmediately()
            appModel.isPopoverVisible = true
            appModel.refreshStatusNow()
            if appModel.peers.isEmpty && !appModel.isDiscovering {
                appModel.refreshPeers(timeoutMs: 1800)
            }
            NSApp.activate(ignoringOtherApps: true)
            pop.show(relativeTo: button.bounds, of: button, preferredEdge: .minY)
        }
    }

    private func showContextMenu() {
        let menu = NSMenu()
        menu.addItem(withTitle: "打开 MiConnectLite 面板", action: #selector(openPopoverFromMenu), keyEquivalent: "")
        menu.addItem(withTitle: "显示快速发送接收框", action: #selector(showShelfFromMenu), keyEquivalent: "")
        menu.addItem(withTitle: "刷新附近小米设备", action: #selector(refreshPeersFromMenu), keyEquivalent: "r")
        menu.addItem(withTitle: "打开接收目录", action: #selector(openInboxFromMenu), keyEquivalent: "")
        menu.addItem(.separator())
        let serviceTitle = appModel.isServiceRunning ? "重启后台服务" : "启动后台服务"
        menu.addItem(withTitle: serviceTitle, action: #selector(restartServiceFromMenu), keyEquivalent: "")
        menu.addItem(.separator())
        menu.addItem(withTitle: "退出 MiConnectLite", action: #selector(quitApp), keyEquivalent: "q")
        for item in menu.items {
            item.target = self
        }
        statusItem?.menu = menu
        statusItem?.button?.performClick(nil)
        statusItem?.menu = nil
    }

    @objc private func openPopoverFromMenu() {
        togglePopover()
    }

    @objc private func showShelfFromMenu() {
        showDropShelf()
    }

    @objc private func refreshPeersFromMenu() {
        appModel.refreshPeers()
    }

    @objc private func openInboxFromMenu() {
        appModel.openInboxFolder()
    }

    @objc private func restartServiceFromMenu() {
        appModel.restartService()
    }

    @objc private func quitApp() {
        appModel.shutdown()
        NSApp.terminate(nil)
    }
}
