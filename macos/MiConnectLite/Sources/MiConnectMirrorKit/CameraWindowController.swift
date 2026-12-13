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
            syncDisplayLayerFrame(bounds)
        }
    }

    var rotationDegrees: Int = 0 {
        didSet {
            guard rotationDegrees != oldValue else { return }
            syncDisplayLayerFrame(bounds)
        }
    }

    var cropToFill = false {
        didSet {
            guard cropToFill != oldValue else { return }
            syncDisplayLayerFrame(bounds)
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
        let quarterSwapped = (rotationDegrees == 90 || rotationDegrees == 270)
        displayLayer.bounds = quarterSwapped
            ? CGRect(x: 0, y: 0, width: rect.height, height: rect.width)
            : CGRect(origin: .zero, size: rect.size)
        displayLayer.position = CGPoint(x: rect.midX, y: rect.midY)
        displayLayer.videoGravity = cropToFill ? .resizeAspectFill : .resizeAspect
        let radians = -CGFloat(rotationDegrees) * .pi / 180.0
        let rot = CATransform3DMakeRotation(radians, 0, 0, 1)
        displayLayer.transform = mirrored
            ? CATransform3DConcat(rot, CATransform3DMakeScale(-1, 1, 1))
            : rot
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
    private let orientationButton = NSPopUpButton(frame: .zero, pullsDown: true)
    private let obsButton = NSPopUpButton(frame: .zero, pullsDown: true)
    private let mirrorButton: NSButton
    private let pinButton: NSButton

    var onSwitchLens: ((UInt32) -> Void)?
    var onSelectOrientationMode: ((CameraOrientationMode) -> Void)?
    var onRotateClockwise: (() -> Void)?
    var onResetRotation: (() -> Void)?
    var onToggleObsDirect: (() -> Void)?
    var onToggleObsLocalStream: (() -> Void)?
    var onCopyLocalStreamURL: (() -> Void)?
    var onOpenCameraExtensionSettings: (() -> Void)?
    var onToggleMirror: (() -> Void)?
    var onTogglePin: (() -> Void)?

    private var activeLensId: UInt32?
    private var lenses: [PhoneLens] = []
    private var switching = false
    private var presentation: CameraPresentation = .defaultLandscape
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

        statusLabel.font = .systemFont(ofSize: 11.5)
        statusLabel.textColor = .secondaryLabelColor
        statusLabel.lineBreakMode = .byTruncatingTail
        statusLabel.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        statusLabel.setContentHuggingPriority(.defaultLow, for: .horizontal)

        lensStack.orientation = .horizontal
        lensStack.spacing = 4
        lensStack.setContentCompressionResistancePriority(.required, for: .horizontal)
        lensStack.setContentHuggingPriority(.required, for: .horizontal)

        mirrorButton.bezelStyle = .rounded
        mirrorButton.controlSize = .small
        mirrorButton.setButtonType(.pushOnPushOff)
        mirrorButton.setContentCompressionResistancePriority(.required, for: .horizontal)
        mirrorButton.target = self
        mirrorButton.action = #selector(handleMirrorTap)

        pinButton.bezelStyle = .rounded
        pinButton.controlSize = .small
        pinButton.setButtonType(.pushOnPushOff)
        pinButton.setContentCompressionResistancePriority(.required, for: .horizontal)
        pinButton.target = self
        pinButton.action = #selector(handlePinTap)

        orientationButton.bezelStyle = .rounded
        orientationButton.controlSize = .small
        orientationButton.autoenablesItems = false
        orientationButton.setContentCompressionResistancePriority(.required, for: .horizontal)
        rebuildOrientationMenu()

        obsButton.bezelStyle = .rounded
        obsButton.controlSize = .small
        obsButton.autoenablesItems = false
        obsButton.setContentCompressionResistancePriority(.required, for: .horizontal)
        rebuildObsMenu()

        let row = NSStackView(
            views: [lensStack, statusLabel, orientationButton, obsButton, mirrorButton, pinButton]
        )
        row.orientation = .horizontal
        row.alignment = .centerY
        row.spacing = 8
        row.translatesAutoresizingMaskIntoConstraints = false
        addSubview(row)
        NSLayoutConstraint.activate([
            row.leadingAnchor.constraint(equalTo: leadingAnchor, constant: 10),
            row.trailingAnchor.constraint(equalTo: trailingAnchor, constant: -10),
            row.topAnchor.constraint(equalTo: topAnchor, constant: 6),
            row.bottomAnchor.constraint(equalTo: bottomAnchor, constant: -6),
        ])
    }

    required init?(coder: NSCoder) {
        fatalError("init(coder:) has not been implemented")
    }

    func setStatus(_ text: String, isError: Bool = false) {
        statusLabel.stringValue = text
        statusLabel.toolTip = text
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
            let button = NSButton(title: lens.shortTitle, target: self, action: #selector(handleLensTap(_:)))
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

    func updatePresentation(_ presentation: CameraPresentation) {
        self.presentation = presentation
        rebuildOrientationMenu()
    }

    private func rebuildOrientationMenu() {
        let menu = NSMenu()
        let baseLabel: String
        switch presentation.mode {
        case .auto:
            baseLabel = presentation.portrait ? "竖屏(自动)" : "横屏(自动)"
        case .landscape:
            baseLabel = "横屏 16:9"
        case .portrait:
            baseLabel = presentation.cropToFill ? "竖屏裁切" : "竖屏 9:16"
        }
        let rotSuffix = presentation.rotationDegrees == 0 ? "" : " · \(presentation.rotationDegrees)°"
        menu.addItem(withTitle: "\(baseLabel)\(rotSuffix)", action: nil, keyEquivalent: "")

        let autoItem = NSMenuItem(
            title: "自动（按视频流原比例，不裁切）",
            action: #selector(handleOrientationAutoTap),
            keyEquivalent: ""
        )
        autoItem.target = self
        autoItem.state = presentation.mode == .auto ? .on : .off
        menu.addItem(autoItem)

        let landscapeItem = NSMenuItem(
            title: "横屏（16:9）",
            action: #selector(handleOrientationLandscapeTap),
            keyEquivalent: ""
        )
        landscapeItem.target = self
        landscapeItem.state = presentation.mode == .landscape ? .on : .off
        menu.addItem(landscapeItem)

        let portraitItem = NSMenuItem(
            title: "竖屏裁切（9:16）",
            action: #selector(handleOrientationPortraitTap),
            keyEquivalent: ""
        )
        portraitItem.target = self
        portraitItem.state = presentation.mode == .portrait ? .on : .off
        menu.addItem(portraitItem)

        menu.addItem(.separator())

        let rotateTitle = presentation.rotationDegrees == 0
            ? "顺时针旋转 90°"
            : "顺时针旋转 90°（当前 \(presentation.rotationDegrees)°）"
        let rotateItem = NSMenuItem(
            title: rotateTitle,
            action: #selector(handleRotateClockwiseTap),
            keyEquivalent: ""
        )
        rotateItem.target = self
        menu.addItem(rotateItem)

        if presentation.rotationDegrees != 0 {
            let resetItem = NSMenuItem(
                title: "重置旋转（0°）",
                action: #selector(handleResetRotationTap),
                keyEquivalent: ""
            )
            resetItem.target = self
            menu.addItem(resetItem)
        }

        orientationButton.menu = menu
    }

    @objc private func handleOrientationAutoTap() {
        onSelectOrientationMode?(.auto)
    }

    @objc private func handleOrientationPortraitTap() {
        onSelectOrientationMode?(.portrait)
    }

    @objc private func handleOrientationLandscapeTap() {
        onSelectOrientationMode?(.landscape)
    }

    @objc private func handleRotateClockwiseTap() {
        onRotateClockwise?()
    }

    @objc private func handleResetRotationTap() {
        onResetRotation?()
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
            title = "OBS"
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
    private var presentation: CameraPresentation = .defaultLandscape
    private var appliedPortrait: Bool?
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
        controlBar.onSelectOrientationMode = { [weak self] mode in
            _ = self?.session?.setOrientationMode(mode)
        }
        controlBar.onRotateClockwise = { [weak self] in
            _ = self?.session?.rotateClockwise()
        }
        controlBar.onResetRotation = { [weak self] in
            _ = self?.session?.resetRotation()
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
            self.obsSink.updatePresentation(self.presentation, mirrored: self.mirrored)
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
        if presentation.portrait {
            parts.append(presentation.cropToFill ? "竖屏裁切 9:16" : "竖屏 9:16")
        } else {
            parts.append("横屏 16:9")
        }
        if presentation.rotationDegrees != 0 {
            parts.append("旋转 \(presentation.rotationDegrees)°")
        }
        if obsSink.isRunning {
            parts.append("OBS 直推中")
        }
        if let url = localStreamURL {
            parts.append("本地流 \(url)")
        }
        controlBar.setStatus(parts.joined(separator: " · "))
    }

    private func applyPresentation(_ next: CameraPresentation) {
        let orientationFlipped = appliedPortrait != next.portrait
        let animateResize = appliedPortrait != nil && orientationFlipped
        presentation = next
        appliedPortrait = next.portrait

        canvasView.rotationDegrees = Int(next.rotationDegrees)
        canvasView.cropToFill = next.cropToFill
        obsSink.updatePresentation(next, mirrored: mirrored)
        controlBar.updatePresentation(next)
        refreshStatusSummary()

        if orientationFlipped {
            resizeWindow(portrait: next.portrait, animated: animateResize)
        }
    }

    private func resizeWindow(portrait: Bool, animated: Bool) {
        let visible = window.screen?.visibleFrame
            ?? NSScreen.main?.visibleFrame
            ?? NSRect(x: 0, y: 0, width: 1440, height: 900)
        let titleBarHeight = max(0, window.frame.height - window.contentLayoutRect.height)
        let maxCanvasHeight = max(360, visible.height - titleBarHeight - Self.controlBarHeight - 40)
        let maxCanvasWidth = max(400, visible.width - 60)

        let canvasSize: NSSize
        if portrait {
            let targetHeight = min(768, maxCanvasHeight)
            let targetWidth = max(400, min((targetHeight * 9 / 16).rounded(), maxCanvasWidth))
            let adjustedHeight = min((targetWidth * 16 / 9).rounded(), maxCanvasHeight)
            canvasSize = NSSize(width: targetWidth, height: adjustedHeight)
            window.minSize = NSSize(width: 390, height: 500)
        } else {
            let targetWidth = min(960, maxCanvasWidth)
            let targetHeight = min((targetWidth * 9 / 16).rounded(), maxCanvasHeight)
            let adjustedWidth = min((targetHeight * 16 / 9).rounded(), maxCanvasWidth)
            canvasSize = NSSize(width: max(480, adjustedWidth), height: max(270, targetHeight))
            window.minSize = NSSize(width: 480, height: 270 + Self.controlBarHeight)
        }

        let targetContent = NSRect(
            origin: .zero,
            size: NSSize(width: canvasSize.width, height: canvasSize.height + Self.controlBarHeight)
        )
        var targetFrame = window.frameRect(forContentRect: targetContent)
        let centerX = window.frame.midX
        let centerY = window.frame.midY
        targetFrame.origin.x = (centerX - targetFrame.width / 2).rounded()
        targetFrame.origin.y = (centerY - targetFrame.height / 2).rounded()
        targetFrame.origin.x = min(max(targetFrame.origin.x, visible.minX), visible.maxX - targetFrame.width)
        targetFrame.origin.y = min(max(targetFrame.origin.y, visible.minY), visible.maxY - targetFrame.height)
        window.setFrame(targetFrame, display: true, animate: animated)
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
                obsSink.updatePresentation(presentation, mirrored: mirrored)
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
        case .orientationChanged(_, let presentation):
            applyPresentation(presentation)
        case .stopped(let reason):
            controlBar.setStatus(reason)
            if !closing {
                close()
            }
        case .error(let message):
            controlBar.setStatus("相机错误：\(message)", isError: true)
        }
    }

    public func bringToFront() {
        guard !closing else { return }
        if window.isMiniaturized {
            window.deminiaturize(nil)
        }
        window.makeKeyAndOrderFront(nil)
        NSApp.activate(ignoringOtherApps: true)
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
