import AppKit
import Combine
import Darwin
import MiConnectCore
import SwiftUI

private final class KeyableMenuPanel: NSPanel {
    override var canBecomeKey: Bool { true }
    override var canBecomeMain: Bool { false }
}

@main
@MainActor
final class AppDelegate: NSObject, NSApplicationDelegate, NSWindowDelegate {
    private let appModel = AppModel()
    private lazy var dropShelf = DropShelfController(appModel: appModel)
    private var statusItem: NSStatusItem?
    private var menuPanel: KeyableMenuPanel?
    private var globalClickMonitor: Any?
    private var localKeyMonitor: Any?
    private var dragMonitor: DragMonitor?
    private var dropOverlay: StatusBarDropOverlayView?
    private var cancellables: Set<AnyCancellable> = []

    private let panelSize = NSSize(width: 380, height: 540)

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
        removePanelMonitors()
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

    private func ensureMenuPanel() -> KeyableMenuPanel {
        if let existing = menuPanel {
            return existing
        }
        let panel = KeyableMenuPanel(
            contentRect: NSRect(origin: .zero, size: panelSize),
            styleMask: [.nonactivatingPanel, .borderless, .fullSizeContentView],
            backing: .buffered,
            defer: false
        )
        panel.isOpaque = false
        panel.backgroundColor = .clear
        panel.hasShadow = true
        panel.level = .statusBar
        panel.collectionBehavior = [.transient, .moveToActiveSpace, .ignoresCycle]
        panel.isMovable = false
        panel.isReleasedWhenClosed = false
        panel.delegate = self

        let hosting = NSHostingController(rootView: PopoverRootView(appModel: appModel))
        hosting.view.wantsLayer = true
        hosting.view.layer?.backgroundColor = NSColor.clear.cgColor
        panel.contentViewController = hosting
        self.menuPanel = panel
        return panel
    }

    private func statusItemScreenRect() -> NSRect? {
        guard let button = statusItem?.button, let window = button.window else { return nil }
        let inWindow = button.convert(button.bounds, to: nil)
        return window.convertToScreen(inWindow)
    }

    private func installPanelMonitors() {
        removePanelMonitors()
        globalClickMonitor = NSEvent.addGlobalMonitorForEvents(
            matching: [.leftMouseDown, .rightMouseDown]
        ) { [weak self] _ in
            Task { @MainActor [weak self] in
                guard let self, let panel = self.menuPanel, panel.isVisible else { return }
                guard NSApp.modalWindow == nil else { return }
                let mouseLoc = NSEvent.mouseLocation
                if let itemRect = self.statusItemScreenRect(), itemRect.contains(mouseLoc) {
                    return
                }
                if !panel.frame.contains(mouseLoc) {
                    self.closeMenuPanel()
                }
            }
        }
        localKeyMonitor = NSEvent.addLocalMonitorForEvents(matching: .keyDown) { [weak self] event in
            if event.keyCode == 53, let self, self.menuPanel?.isVisible == true, NSApp.modalWindow == nil {
                self.closeMenuPanel()
                return nil
            }
            return event
        }
    }

    private func removePanelMonitors() {
        if let globalClickMonitor {
            NSEvent.removeMonitor(globalClickMonitor)
            self.globalClickMonitor = nil
        }
        if let localKeyMonitor {
            NSEvent.removeMonitor(localKeyMonitor)
            self.localKeyMonitor = nil
        }
    }

    private func closeMenuPanel() {
        removePanelMonitors()
        guard let panel = menuPanel else { return }
        menuPanel = nil
        panel.orderOut(nil)
        panel.contentViewController = nil
        appModel.isPopoverVisible = false
        DispatchQueue.main.async {
            malloc_zone_pressure_relief(nil, 0)
        }
    }

    func windowDidResignKey(_ notification: Notification) {
        guard let closing = notification.object as? NSWindow, closing === menuPanel else { return }
        guard NSApp.modalWindow == nil else { return }
        if let itemRect = statusItemScreenRect(), itemRect.contains(NSEvent.mouseLocation) {
            return
        }
        closeMenuPanel()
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
        if menuPanel?.isVisible == true {
            closeMenuPanel()
        }
        dropShelf.showForIncomingDrag(anchorScreenRect: statusItemScreenRect())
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
        guard let button = statusItem?.button, let buttonWindow = button.window else { return }
        if let panel = menuPanel, panel.isVisible {
            closeMenuPanel()
            return
        }

        let panel = ensureMenuPanel()
        dropShelf.hideImmediately()
        appModel.isPopoverVisible = true
        appModel.refreshStatusNow()
        if appModel.peers.isEmpty && !appModel.isDiscovering {
            appModel.refreshPeers(timeoutMs: 1800)
        }

        let anchorRect = statusItemScreenRect() ?? buttonWindow.frame
        let screenFrame = (buttonWindow.screen ?? NSScreen.main)?.visibleFrame
            ?? NSRect(x: 0, y: 0, width: 1440, height: 900)
        var x = anchorRect.midX - panelSize.width * 0.5
        x = min(max(x, screenFrame.minX + 8), screenFrame.maxX - panelSize.width - 8)
        var y = anchorRect.minY - panelSize.height - 6
        if y < screenFrame.minY + 8 {
            y = screenFrame.minY + 8
        }
        panel.setFrame(
            NSRect(x: x.rounded(), y: y.rounded(), width: panelSize.width, height: panelSize.height),
            display: true
        )
        NSApp.activate(ignoringOtherApps: true)
        panel.makeKeyAndOrderFront(nil)
        installPanelMonitors()
    }

    private func showContextMenu() {
        if menuPanel?.isVisible == true {
            closeMenuPanel()
        }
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
