import AppKit
import AVFoundation
import Foundation
import MiConnectCore
import SwiftUI

@MainActor
private final class CameraCanvasNSView: NSView {
    let displayLayer = AVSampleBufferDisplayLayer()

    var mirrored = false {
        didSet {
            guard mirrored != oldValue else { return }
            applyTransform()
        }
    }

    override init(frame frameRect: NSRect) {
        super.init(frame: frameRect)
        wantsLayer = true
        layerContentsPlacement = .scaleProportionallyToFit
        layerContentsRedrawPolicy = .never
        layer = CALayer()
        layer?.isOpaque = true
        layer?.backgroundColor = NSColor.black.cgColor
        layer?.masksToBounds = true
        displayLayer.videoGravity = .resizeAspect
        displayLayer.isOpaque = true
        displayLayer.masksToBounds = true
        displayLayer.backgroundColor = NSColor.black.cgColor
        displayLayer.actions = [
            "bounds": NSNull(),
            "position": NSNull(),
            "frame": NSNull(),
            "transform": NSNull(),
        ]
        layer?.addSublayer(displayLayer)
    }

    required init?(coder: NSCoder) {
        fatalError("init(coder:) has not been implemented")
    }

    private func syncDisplayLayerFrame(_ rect: NSRect) {
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        displayLayer.frame = rect
        applyTransform()
        CATransaction.commit()
    }

    private func applyTransform() {
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        displayLayer.transform = mirrored
            ? CATransform3DMakeScale(-1, 1, 1)
            : CATransform3DIdentity
        CATransaction.commit()
    }

    override func setFrameSize(_ newSize: NSSize) {
        super.setFrameSize(newSize)
        syncDisplayLayerFrame(NSRect(origin: .zero, size: newSize))
    }

    override func layout() {
        super.layout()
        syncDisplayLayerFrame(bounds)
    }
}

@MainActor
private final class CameraControlBarView: NSView {
    private let statusLabel = NSTextField(labelWithString: "正在连接手机相机…")
    private let lensStack = NSStackView()
    private let obsButton = NSPopUpButton(frame: .zero, pullsDown: true)
    private let mirrorButton: NSButton
    private let pinButton: NSButton

    var onSwitchLens: ((UInt32) -> Void)?
    var onToggleObsDirect: (() -> Void)?
    var onToggleObsLocalStream: (() -> Void)?
    var onCopyLocalStreamURL: (() -> Void)?
    var onOpenCameraExtensionSettings: (() -> Void)?
    var onToggleMirror: (() -> Void)?
    var onTogglePin: (() -> Void)?

    private var activeLensId: UInt32?
    private var lenses: [PhoneLens] = []
    private var switching = false
    private var obsDirectActive = false
    private var localStreamURL: String?

    override init(frame frameRect: NSRect) {
        mirrorButton = NSButton(
            title: "镜像",
            target: nil,
            action: nil
        )
        pinButton = NSButton(
            title: "置顶",
            target: nil,
            action: nil
        )
        super.init(frame: frameRect)
        wantsLayer = true
        layer?.backgroundColor = NSColor.windowBackgroundColor.cgColor

        statusLabel.font = .systemFont(ofSize: 12)
        statusLabel.textColor = .secondaryLabelColor
        statusLabel.lineBreakMode = .byTruncatingTail
        statusLabel.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)

        lensStack.orientation = .horizontal
        lensStack.spacing = 6

        mirrorButton.bezelStyle = .rounded
        mirrorButton.controlSize = .small
        mirrorButton.setButtonType(.pushOnPushOff)
        mirrorButton.target = self
        mirrorButton.action = #selector(handleMirrorTap)

        pinButton.bezelStyle = .rounded
        pinButton.controlSize = .small
        pinButton.setButtonType(.pushOnPushOff)
        pinButton.target = self
        pinButton.action = #selector(handlePinTap)

        obsButton.bezelStyle = .rounded
        obsButton.controlSize = .small
        obsButton.autoenablesItems = false
        rebuildObsMenu()

        let spacer = NSView()
        spacer.setContentHuggingPriority(.defaultLow, for: .horizontal)

        let row = NSStackView(views: [statusLabel, spacer, lensStack, obsButton, mirrorButton, pinButton])
        row.orientation = .horizontal
        row.alignment = .centerY
        row.spacing = 8
        row.translatesAutoresizingMaskIntoConstraints = false
        addSubview(row)
        NSLayoutConstraint.activate([
            row.leadingAnchor.constraint(equalTo: leadingAnchor, constant: 12),
            row.trailingAnchor.constraint(equalTo: trailingAnchor, constant: -12),
            row.topAnchor.constraint(equalTo: topAnchor, constant: 6),
            row.bottomAnchor.constraint(equalTo: bottomAnchor, constant: -6),
        ])
    }

    required init?(coder: NSCoder) {
        fatalError("init(coder:) has not been implemented")
    }

    func setStatus(_ text: String, isError: Bool = false) {
        statusLabel.stringValue = text
        statusLabel.textColor = isError ? .systemRed : .secondaryLabelColor
    }

    func setMirrored(_ mirrored: Bool) {
        mirrorButton.state = mirrored ? .on : .off
    }

    func setPinned(_ pinned: Bool) {
        pinButton.state = pinned ? .on : .off
    }

    func updateLenses(_ lenses: [PhoneLens], activeId: UInt32, switching: Bool) {
        self.lenses = lenses
        self.activeLensId = activeId
        self.switching = switching
        rebuildLensButtons()
    }

    private func rebuildLensButtons() {
        for view in lensStack.arrangedSubviews {
            lensStack.removeArrangedSubview(view)
            view.removeFromSuperview()
        }
        guard lenses.count > 1 else { return }
        for lens in lenses {
            let button = NSButton(title: lens.title, target: self, action: #selector(handleLensTap(_:)))
            button.tag = Int(lens.cameraId)
            button.bezelStyle = .rounded
            button.controlSize = .small
            button.setButtonType(.pushOnPushOff)
            button.state = (lens.cameraId == activeLensId) ? .on : .off
            button.isEnabled = !switching
            lensStack.addArrangedSubview(button)
        }
    }

    @objc private func handleLensTap(_ sender: NSButton) {
        let targetId = UInt32(sender.tag)
        if targetId == activeLensId {
            sender.state = .on
            return
        }
        switching = true
        rebuildLensButtons()
        onSwitchLens?(targetId)
    }

    func updateObsState(directActive: Bool, localStreamURL: String?) {
        self.obsDirectActive = directActive
        self.localStreamURL = localStreamURL
        rebuildObsMenu()
    }

    private func rebuildObsMenu() {
        let menu = NSMenu()
        let title: String
        if obsDirectActive && localStreamURL != nil {
            title = "OBS · 双路"
        } else if obsDirectActive {
            title = "OBS · 直推"
        } else if localStreamURL != nil {
            title = "OBS · 本地流"
        } else {
            title = "OBS 虚拟相机"
        }
        menu.addItem(withTitle: title, action: nil, keyEquivalent: "")

        let directItem = NSMenuItem(
            title: "直推到 OBS 虚拟摄像头（免开 OBS）",
            action: #selector(handleObsDirectTap),
            keyEquivalent: ""
        )
        directItem.target = self
        directItem.state = obsDirectActive ? .on : .off
        menu.addItem(directItem)

        let localItem = NSMenuItem(
            title: "本地流给 OBS 媒体源（MPEG-TS）",
            action: #selector(handleObsLocalStreamTap),
            keyEquivalent: ""
        )
        localItem.target = self
        localItem.state = localStreamURL != nil ? .on : .off
        menu.addItem(localItem)

        if let url = localStreamURL {
            let copyItem = NSMenuItem(
                title: "复制本地流地址（\(url)）",
                action: #selector(handleCopyLocalStreamTap),
                keyEquivalent: ""
            )
            copyItem.target = self
            menu.addItem(copyItem)
        }

        menu.addItem(.separator())
        let settingsItem = NSMenuItem(
            title: "打开系统「相机扩展」设置…",
            action: #selector(handleOpenSettingsTap),
            keyEquivalent: ""
        )
        settingsItem.target = self
        menu.addItem(settingsItem)

        obsButton.menu = menu
    }

    @objc private func handleObsDirectTap() {
        onToggleObsDirect?()
    }

    @objc private func handleObsLocalStreamTap() {
        onToggleObsLocalStream?()
    }

    @objc private func handleCopyLocalStreamTap() {
        onCopyLocalStreamURL?()
    }

    @objc private func handleOpenSettingsTap() {
        onOpenCameraExtensionSettings?()
    }

    @objc private func handleMirrorTap() {
        onToggleMirror?()
    }

    @objc private func handlePinTap() {
        onTogglePin?()
    }
}

private final class CameraStreamIDBox: @unchecked Sendable {
    private let lock = NSLock()
    private var value = UUID()

    var current: UUID {
        lock.withLock { value }
    }

    @discardableResult
    func rotate() -> UUID {
        let next = UUID()
        lock.withLock { value = next }
        return next
    }
}

@MainActor
public final class CameraWindowController: NSObject, NSWindowDelegate {
    private static let controlBarHeight: CGFloat = 38

    private let peerLabel: String
    private let onClosed: () -> Void
    private let window: NSWindow
    private let canvasView = CameraCanvasNSView(frame: .zero)
    private let controlBar = CameraControlBarView(frame: .zero)
    private let renderer: MirrorVideoRenderer
    private let obsSink = ObsVirtualCameraSink()
    private let streamIDBox = CameraStreamIDBox()

    private var session: ManagedCameraSession?
    private var activeLensId: UInt32?
    private var lenses: [PhoneLens] = []
    private var localStreamURL: String?
    private var lastBaseStatus = "正在连接手机相机…"
    private var mirrored = false
    private var pinned = false
    private var closing = false

    public var hasPendingTeardown: Bool {
        session != nil && !closing
    }

    public init(peerLabel: String, onClosed: @escaping () -> Void) {
        self.peerLabel = peerLabel
        self.onClosed = onClosed
        self.renderer = MirrorVideoRenderer(displayLayer: canvasView.displayLayer)

        let initialRect = NSRect(x: 0, y: 0, width: 960, height: 540 + Self.controlBarHeight)
        let style: NSWindow.StyleMask = [.titled, .closable, .miniaturizable, .resizable]
        let win = NSWindow(
            contentRect: initialRect,
            styleMask: style,
            backing: .buffered,
            defer: false
        )
        win.title = "手机相机 · \(peerLabel)"
        win.backgroundColor = .black
        win.minSize = NSSize(width: 480, height: 270 + Self.controlBarHeight)
        win.isReleasedWhenClosed = false
        win.center()
        self.window = win
        super.init()

        win.delegate = self
        setupLayout()
        wireControls()
    }

    private func setupLayout() {
        let container = NSView(frame: window.contentLayoutRect)
        container.autoresizingMask = [.width, .height]
        canvasView.translatesAutoresizingMaskIntoConstraints = false
        controlBar.translatesAutoresizingMaskIntoConstraints = false
        container.addSubview(canvasView)
        container.addSubview(controlBar)
        NSLayoutConstraint.activate([
            canvasView.leadingAnchor.constraint(equalTo: container.leadingAnchor),
            canvasView.trailingAnchor.constraint(equalTo: container.trailingAnchor),
            canvasView.topAnchor.constraint(equalTo: container.topAnchor),
            canvasView.bottomAnchor.constraint(equalTo: controlBar.topAnchor),
            controlBar.leadingAnchor.constraint(equalTo: container.leadingAnchor),
            controlBar.trailingAnchor.constraint(equalTo: container.trailingAnchor),
            controlBar.bottomAnchor.constraint(equalTo: container.bottomAnchor),
            controlBar.heightAnchor.constraint(equalToConstant: Self.controlBarHeight),
        ])
        window.contentView = container
    }

    private func wireControls() {
        controlBar.onSwitchLens = { [weak self] targetId in
            guard let self, let session = self.session else { return }
            self.controlBar.setStatus("正在切换镜头…")
            self.renderer.reset()
            self.obsSink.resetDecoder()
            let nextID = self.streamIDBox.rotate()
            self.renderer.begin(streamID: nextID)
            session.switchLens(targetId)
        }
        controlBar.onToggleObsDirect = { [weak self] in
            self?.toggleObsDirectSink()
        }
        controlBar.onToggleObsLocalStream = { [weak self] in
            guard let self, let session = self.session else { return }
            let enable = self.localStreamURL == nil
            _ = session.setLocalStream(enable)
        }
        controlBar.onCopyLocalStreamURL = { [weak self] in
            guard let self, let url = self.localStreamURL else { return }
            self.copyLocalStreamURL(url)
        }
        controlBar.onOpenCameraExtensionSettings = {
            if let url = URL(string: "x-apple.systempreferences:com.apple.LoginItems-Settings.extension") {
                NSWorkspace.shared.open(url)
            }
        }
        controlBar.onToggleMirror = { [weak self] in
            guard let self else { return }
            self.mirrored.toggle()
            self.canvasView.mirrored = self.mirrored
            self.controlBar.setMirrored(self.mirrored)
        }
        controlBar.onTogglePin = { [weak self] in
            guard let self else { return }
            self.pinned.toggle()
            self.window.level = self.pinned ? .floating : .normal
            self.controlBar.setPinned(self.pinned)
        }
    }

    public func start(options: MirrorStartOptions, cameraId: UInt32? = nil) {
        activeLensId = cameraId
        let initialStream = streamIDBox.rotate()
        renderer.begin(streamID: initialStream)
        window.makeKeyAndOrderFront(nil)
        NSApp.activate(ignoringOtherApps: true)

        let renderer = self.renderer
        let obsSink = self.obsSink
        let idBox = self.streamIDBox
        do {
            session = try ManagedCameraSession(
                options: options,
                cameraId: cameraId,
                onVideo: { data, codec, pts, isKeyframe in
                    renderer.enqueue(
                        annexB: data,
                        codec: codec,
                        pts90kHz: pts,
                        isKeyframe: isKeyframe,
                        streamID: idBox.current
                    )
                    if obsSink.isRunning {
                        obsSink.enqueue(annexB: data, codec: codec)
                    }
                },
                onState: { [weak self] event in
                    Task { @MainActor [weak self] in
                        self?.handleState(event)
                    }
                }
            )
        } catch {
            controlBar.setStatus("无法启动手机相机：\(error.localizedDescription)", isError: true)
        }
    }

    private func toggleObsDirectSink() {
        if obsSink.isRunning {
            obsSink.stop()
            controlBar.updateObsState(directActive: false, localStreamURL: localStreamURL)
            refreshStatusSummary()
            return
        }
        do {
            try obsSink.start()
            controlBar.updateObsState(directActive: true, localStreamURL: localStreamURL)
            refreshStatusSummary()
        } catch {
            controlBar.updateObsState(directActive: false, localStreamURL: localStreamURL)
            controlBar.setStatus(error.localizedDescription, isError: true)
        }
    }

    private func copyLocalStreamURL(_ url: String) {
        let pb = NSPasteboard.general
        pb.clearContents()
        pb.setString(url, forType: .string)
        controlBar.setStatus("已复制 OBS 媒体源地址：\(url)")
    }

    private func refreshStatusSummary() {
        var parts = [lastBaseStatus]
        if obsSink.isRunning {
            parts.append("OBS 虚拟相机直推中")
        }
        if let url = localStreamURL {
            parts.append("本地流 \(url)")
        }
        controlBar.setStatus(parts.joined(separator: " · "))
    }

    private func handleState(_ event: CameraStreamEvent) {
        switch event {
        case .connecting:
            lastBaseStatus = "正在连接并授权手机相机…"
            controlBar.setStatus(lastBaseStatus)
        case .streaming(let cameraId, let facing, let width, let height, let lenses):
            let lensChanged = activeLensId != cameraId || self.lenses.isEmpty
            activeLensId = cameraId
            self.lenses = lenses
            if lensChanged {
                mirrored = (facing == "front")
                canvasView.mirrored = mirrored
                controlBar.setMirrored(mirrored)
            }
            let title = lenses.first(where: { $0.cameraId == cameraId })?.title
                ?? (facing == "front" ? "前置镜头" : "后置镜头")
            controlBar.updateLenses(lenses, activeId: cameraId, switching: false)
            lastBaseStatus = "\(title) · \(width)×\(height)"
            refreshStatusSummary()
            window.title = "手机相机 · \(peerLabel)（\(title)）"
        case .localStreamChanged(let url):
            localStreamURL = url
            controlBar.updateObsState(directActive: obsSink.isRunning, localStreamURL: url)
            if let url {
                copyLocalStreamURL(url)
            } else {
                refreshStatusSummary()
            }
        case .orientationChanged:
            break
        case .stopped(let reason):
            controlBar.setStatus(reason)
            if !closing {
                close()
            }
        case .error(let message):
            controlBar.setStatus("相机错误：\(message)", isError: true)
        }
    }

    public func close() {
        guard !closing else { return }
        closing = true
        let activeSession = session
        session = nil
        obsSink.stop()
        renderer.reset()
        window.orderOut(nil)
        if let activeSession {
            Task { @MainActor [weak self] in
                await Task.detached(priority: .userInitiated) {
                    activeSession.stop()
                }.value
                self?.onClosed()
            }
        } else {
            onClosed()
        }
    }

    public func windowShouldClose(_ sender: NSWindow) -> Bool {
        close()
        return false
    }
}
