import AppKit
import AVFoundation
import CoreMedia
import CoreVideo
import Foundation
import MiConnectCore

public struct ParsedAccessUnit: Sendable, Equatable {
    public let vpsList: [Data]
    public let spsList: [Data]
    public let ppsList: [Data]
    public let samplePayload: Data
    public let containsMediaSlice: Bool
}

public enum MirrorVideoParser {
    /// Splits an Annex-B byte stream (`00 00 01` / `00 00 00 01`) into individual NAL units.
    public static func splitAnnexBNALUs(_ data: Data) -> [Data] {
        var ranges: [(start: Int, naluStart: Int)] = []
        let count = data.count
        guard count >= 4 else { return [] }

        data.withUnsafeBytes { raw in
            let bytes = raw.bindMemory(to: UInt8.self)
            var i = 0
            while i + 3 <= count {
                if i + 4 <= count,
                   bytes[i] == 0, bytes[i + 1] == 0, bytes[i + 2] == 0, bytes[i + 3] == 1
                {
                    ranges.append((i, i + 4))
                    i += 4
                } else if bytes[i] == 0, bytes[i + 1] == 0, bytes[i + 2] == 1 {
                    ranges.append((i, i + 3))
                    i += 3
                } else {
                    i += 1
                }
            }
        }

        var nalus: [Data] = []
        nalus.reserveCapacity(ranges.count)
        for idx in 0..<ranges.count {
            let start = ranges[idx].naluStart
            let end = (idx + 1 < ranges.count) ? ranges[idx + 1].start : count
            if start < end {
                nalus.append(data.subdata(in: start..<end))
            }
        }
        return nalus
    }

    /// Separates H.264/HEVC parameter sets (VPS/SPS/PPS) from frame slices and builds a
    /// 4-byte big-endian length-prefixed AVCC/HVCC sample payload for VideoToolbox.
    public static func parseAccessUnit(_ annexB: Data, codec: MirrorCodec) -> ParsedAccessUnit {
        let nalus = splitAnnexBNALUs(annexB)
        var vpsList: [Data] = []
        var spsList: [Data] = []
        var ppsList: [Data] = []
        var payload = Data()

        for nalu in nalus {
            guard let b0 = nalu.first else { continue }
            switch codec {
            case .h264:
                let naluType = b0 & 0x1F
                if naluType == 7 {
                    spsList.append(nalu)
                    continue
                }
                if naluType == 8 {
                    ppsList.append(nalu)
                    continue
                }
                if naluType == 9 { // AUD
                    continue
                }
            case .hevc:
                let naluType = (b0 >> 1) & 0x3F
                if naluType == 32 {
                    vpsList.append(nalu)
                    continue
                }
                if naluType == 33 {
                    spsList.append(nalu)
                    continue
                }
                if naluType == 34 {
                    ppsList.append(nalu)
                    continue
                }
                if naluType == 35 { // AUD
                    continue
                }
            }

            var lengthBE = UInt32(nalu.count).bigEndian
            withUnsafeBytes(of: &lengthBE) { payload.append(contentsOf: $0) }
            payload.append(nalu)
        }

        return ParsedAccessUnit(
            vpsList: vpsList,
            spsList: spsList,
            ppsList: ppsList,
            samplePayload: payload,
            containsMediaSlice: !payload.isEmpty
        )
    }
}

@MainActor
private final class MirrorVideoRenderer {
    private let displayLayer: AVSampleBufferDisplayLayer
    private var formatDescription: CMVideoFormatDescription?
    private var activeCodec: MirrorCodec?
    private var cachedVps: [Data] = []
    private var cachedSps: [Data] = []
    private var cachedPps: [Data] = []
    private var fallbackFrameIndex: Int64 = 0

    init(displayLayer: AVSampleBufferDisplayLayer) {
        self.displayLayer = displayLayer
    }

    func enqueue(annexB: Data, codec: MirrorCodec, pts90kHz: UInt64?) {
        let parsed = MirrorVideoParser.parseAccessUnit(annexB, codec: codec)
        if activeCodec != codec {
            activeCodec = codec
            formatDescription = nil
            cachedVps = []
            cachedSps = []
            cachedPps = []
        }

        var paramsChanged = false
        if !parsed.vpsList.isEmpty && parsed.vpsList != cachedVps {
            cachedVps = parsed.vpsList
            paramsChanged = true
        }
        if !parsed.spsList.isEmpty && parsed.spsList != cachedSps {
            cachedSps = parsed.spsList
            paramsChanged = true
        }
        if !parsed.ppsList.isEmpty && parsed.ppsList != cachedPps {
            cachedPps = parsed.ppsList
            paramsChanged = true
        }

        if paramsChanged || formatDescription == nil {
            formatDescription = makeFormatDescription(codec: codec)
        }

        guard parsed.containsMediaSlice, let formatDescription else { return }
        guard let sampleBuffer = makeSampleBuffer(
            payload: parsed.samplePayload,
            formatDescription: formatDescription,
            pts90kHz: pts90kHz
        ) else {
            return
        }

        let renderer = displayLayer.sampleBufferRenderer
        if renderer.status == .failed {
            renderer.flush(removingDisplayedImage: false)
        }
        renderer.enqueue(sampleBuffer)
    }

    func reset() {
        displayLayer.sampleBufferRenderer.flush(removingDisplayedImage: true)
        formatDescription = nil
        cachedVps = []
        cachedSps = []
        cachedPps = []
        fallbackFrameIndex = 0
    }

    private func makeFormatDescription(codec: MirrorCodec) -> CMVideoFormatDescription? {
        switch codec {
        case .h264:
            guard !cachedSps.isEmpty, !cachedPps.isEmpty else { return nil }
            let paramSets = cachedSps + cachedPps
            return createFormatDescription(paramSets: paramSets) { count, ptrs, sizes, out in
                CMVideoFormatDescriptionCreateFromH264ParameterSets(
                    allocator: kCFAllocatorDefault,
                    parameterSetCount: count,
                    parameterSetPointers: ptrs,
                    parameterSetSizes: sizes,
                    nalUnitHeaderLength: 4,
                    formatDescriptionOut: out
                )
            }
        case .hevc:
            guard !cachedVps.isEmpty, !cachedSps.isEmpty, !cachedPps.isEmpty else { return nil }
            let paramSets = cachedVps + cachedSps + cachedPps
            return createFormatDescription(paramSets: paramSets) { count, ptrs, sizes, out in
                CMVideoFormatDescriptionCreateFromHEVCParameterSets(
                    allocator: kCFAllocatorDefault,
                    parameterSetCount: count,
                    parameterSetPointers: ptrs,
                    parameterSetSizes: sizes,
                    nalUnitHeaderLength: 4,
                    extensions: nil,
                    formatDescriptionOut: out
                )
            }
        }
    }

    private func createFormatDescription(
        paramSets: [Data],
        creator: (Int, UnsafePointer<UnsafePointer<UInt8>>, UnsafePointer<Int>, UnsafeMutablePointer<CMVideoFormatDescription?>) -> OSStatus
    ) -> CMVideoFormatDescription? {
        let sizes = paramSets.map(\.count)
        var outDesc: CMVideoFormatDescription?
        var pointers: [UnsafePointer<UInt8>] = []
        pointers.reserveCapacity(paramSets.count)

        func recurse(_ index: Int) -> OSStatus {
            if index == paramSets.count {
                return sizes.withUnsafeBufferPointer { sizesBuf in
                    pointers.withUnsafeBufferPointer { ptrsBuf in
                        guard let basePtr = ptrsBuf.baseAddress, let sizePtr = sizesBuf.baseAddress else {
                            return -1
                        }
                        return creator(paramSets.count, basePtr, sizePtr, &outDesc)
                    }
                }
            }
            return paramSets[index].withUnsafeBytes { raw in
                guard let typed = raw.bindMemory(to: UInt8.self).baseAddress else {
                    return -1
                }
                pointers.append(typed)
                return recurse(index + 1)
            }
        }

        let status = recurse(0)
        return status == noErr ? outDesc : nil
    }

    private func makeSampleBuffer(
        payload: Data,
        formatDescription: CMVideoFormatDescription,
        pts90kHz: UInt64?
    ) -> CMSampleBuffer? {
        let count = payload.count
        var blockBuffer: CMBlockBuffer?
        let createStatus = CMBlockBufferCreateWithMemoryBlock(
            allocator: kCFAllocatorDefault,
            memoryBlock: nil,
            blockLength: count,
            blockAllocator: kCFAllocatorDefault,
            customBlockSource: nil,
            offsetToData: 0,
            dataLength: count,
            flags: 0,
            blockBufferOut: &blockBuffer
        )
        guard createStatus == noErr, let blockBuffer else { return nil }

        let replaceStatus = payload.withUnsafeBytes { raw in
            guard let ptr = raw.baseAddress else { return OSStatus(-1) }
            return CMBlockBufferReplaceDataBytes(
                with: ptr,
                blockBuffer: blockBuffer,
                offsetIntoDestination: 0,
                dataLength: count
            )
        }
        guard replaceStatus == noErr else { return nil }

        let pts: CMTime
        if let pts90kHz {
            pts = CMTime(value: Int64(pts90kHz & 0x7FFF_FFFF_FFFF_FFFF), timescale: 90_000)
        } else {
            fallbackFrameIndex += 1
            pts = CMTime(value: fallbackFrameIndex, timescale: 60)
        }
        var timing = CMSampleTimingInfo(
            duration: .invalid,
            presentationTimeStamp: pts,
            decodeTimeStamp: .invalid
        )
        var sampleSize = count
        var sampleBuffer: CMSampleBuffer?
        let sampleStatus = CMSampleBufferCreateReady(
            allocator: kCFAllocatorDefault,
            dataBuffer: blockBuffer,
            formatDescription: formatDescription,
            sampleCount: 1,
            sampleTimingEntryCount: 1,
            sampleTimingArray: &timing,
            sampleSizeEntryCount: 1,
            sampleSizeArray: &sampleSize,
            sampleBufferOut: &sampleBuffer
        )
        guard sampleStatus == noErr, let sampleBuffer else { return nil }

        if let attachments = CMSampleBufferGetSampleAttachmentsArray(sampleBuffer, createIfNecessary: true) {
            let dict = unsafeBitCast(CFArrayGetValueAtIndex(attachments, 0), to: CFMutableDictionary.self)
            CFDictionarySetValue(
                dict,
                Unmanaged.passUnretained(kCMSampleAttachmentKey_DisplayImmediately).toOpaque(),
                Unmanaged.passUnretained(kCFBooleanTrue).toOpaque()
            )
        }
        return sampleBuffer
    }
}

@MainActor
private final class MirrorCanvasNSView: NSView {
    let displayLayer = AVSampleBufferDisplayLayer()
    var phoneSize = CGSize(width: 1080, height: 2400)
    var onTouch: ((MirrorTouchAction, Int32, Int32) -> Void)?
    var onMouse: ((MirrorMouseAction, Int32, Int32, Int32) -> Void)?
    var onCommand: ((MirrorCommandType, Bool) -> Void)?
    var onKey: ((Int32, Int32, Bool, String?) -> Void)?

    override var acceptsFirstResponder: Bool { true }

    override init(frame frameRect: NSRect) {
        super.init(frame: frameRect)
        wantsLayer = true
        layer = CALayer()
        layer?.backgroundColor = NSColor.black.cgColor
        displayLayer.videoGravity = .resizeAspect
        displayLayer.backgroundColor = NSColor.black.cgColor
        layer?.addSublayer(displayLayer)
    }

    required init?(coder: NSCoder) {
        fatalError("init(coder:) has not been implemented")
    }

    override func layout() {
        super.layout()
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        displayLayer.frame = bounds
        CATransaction.commit()
    }

    private func mapPointToPhone(_ event: NSEvent) -> (Int32, Int32)? {
        guard phoneSize.width > 0, phoneSize.height > 0, bounds.width > 0, bounds.height > 0 else {
            return nil
        }
        let pt = convert(event.locationInWindow, from: nil)
        let videoAspect = phoneSize.width / phoneSize.height
        let viewAspect = bounds.width / bounds.height
        let contentRect: CGRect
        if viewAspect > videoAspect {
            let h = bounds.height
            let w = h * videoAspect
            contentRect = CGRect(x: (bounds.width - w) * 0.5, y: 0, width: w, height: h)
        } else {
            let w = bounds.width
            let h = w / videoAspect
            contentRect = CGRect(x: 0, y: (bounds.height - h) * 0.5, width: w, height: h)
        }
        let normX = min(max((pt.x - contentRect.minX) / contentRect.width, 0), 1)
        // AppKit Y=0 is bottom; Android Y=0 is top.
        let normY = min(max(1.0 - (pt.y - contentRect.minY) / contentRect.height, 0), 1)
        let px = Int32((normX * phoneSize.width).rounded())
        let py = Int32((normY * phoneSize.height).rounded())
        return (px, py)
    }

    override func mouseDown(with event: NSEvent) {
        window?.makeFirstResponder(self)
        guard let (x, y) = mapPointToPhone(event) else { return }
        onTouch?(.down, x, y)
    }

    override func mouseDragged(with event: NSEvent) {
        guard let (x, y) = mapPointToPhone(event) else { return }
        onTouch?(.move, x, y)
    }

    override func mouseUp(with event: NSEvent) {
        guard let (x, y) = mapPointToPhone(event) else { return }
        onTouch?(.up, x, y)
    }

    override func rightMouseDown(with event: NSEvent) {
        onCommand?(.back, true)
    }

    override func rightMouseUp(with event: NSEvent) {
        onCommand?(.back, false)
    }

    override func scrollWheel(with event: NSEvent) {
        guard let (x, y) = mapPointToPhone(event) else { return }
        let dy = Int32(event.scrollingDeltaY.rounded())
        guard dy != 0 else { return }
        let action: MirrorMouseAction = dy > 0 ? .wheelForward : .wheelBackward
        onMouse?(action, x, y, dy)
    }

    override func keyDown(with event: NSEvent) {
        switch event.keyCode {
        case 53: // Escape -> Back
            onCommand?(.back, true)
            onCommand?(.back, false)
        case 36, 76: // Return / Enter
            onKey?(66, 0, true, nil)
            onKey?(66, 0, false, nil)
        case 51: // Delete / Backspace
            onKey?(67, 0, true, nil)
            onKey?(67, 0, false, nil)
        case 123: // Left arrow
            onKey?(21, 0, true, nil)
            onKey?(21, 0, false, nil)
        case 124: // Right arrow
            onKey?(22, 0, true, nil)
            onKey?(22, 0, false, nil)
        case 125: // Down arrow
            onKey?(20, 0, true, nil)
            onKey?(20, 0, false, nil)
        case 126: // Up arrow
            onKey?(19, 0, true, nil)
            onKey?(19, 0, false, nil)
        default:
            if let chars = event.characters, !chars.isEmpty {
                onKey?(0, 0, true, chars)
            }
        }
    }
}

/// Phone mirror window powered by Rust `mc_mirror` + VideoToolbox, hosted inside
/// the on-demand `MiConnectMirror` helper executable so closing releases 100% of resources.
@MainActor
public final class MirrorWindowController: NSWindowController, NSWindowDelegate {
    private let canvasView = MirrorCanvasNSView()
    private let renderer: MirrorVideoRenderer
    private let statusIconView = NSImageView()
    private let statusLabel = NSTextField(labelWithString: "正在连接秒享桌面…")
    private let trustActionButton = NSButton()
    private var statusPill = NSView()
    private let trustButton = NSButton()
    private let pinButton = NSButton()
    private var session: ManagedMirrorSession?
    private var isPinned = false
    private var isClosing = false
    private var isStreaming = false
    private var trustLocked = false
    private var trustBound = false
    private var trustEnableStatus: UInt32 = 0
    private var trustAuthenticating = false
    private let onClose: () -> Void

    public init(peerLabel: String, onClose: @escaping () -> Void) {
        self.renderer = MirrorVideoRenderer(displayLayer: canvasView.displayLayer)
        self.onClose = onClose

        let window = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 390, height: 844),
            styleMask: [.titled, .closable, .miniaturizable, .resizable],
            backing: .buffered,
            defer: false
        )
        window.title = "妙享桌面 · \(peerLabel)"
        window.isReleasedWhenClosed = false
        window.minSize = NSSize(width: 260, height: 480)
        window.contentAspectRatio = NSSize(width: 9, height: 20)
        window.backgroundColor = .black
        window.center()

        super.init(window: window)
        window.delegate = self
        setupUI(in: window)
    }

    required init?(coder: NSCoder) {
        fatalError("init(coder:) has not been implemented")
    }

    public func start(options: MirrorStartOptions) {
        stopSession()
        updateStatus("正在连接控制通道…", hidden: false, symbol: "antenna.radiowaves.left.and.right")

        do {
            let newSession = try ManagedMirrorSession(
                options: options,
                onVideo: { [weak self] data, codec, pts, _ in
                    Task { @MainActor [weak self] in
                        self?.renderer.enqueue(annexB: data, codec: codec, pts90kHz: pts)
                    }
                },
                onState: { [weak self] state in
                    Task { @MainActor [weak self] in
                        self?.handleState(state)
                    }
                }
            )
            self.session = newSession
            refreshTrustDockButton()
            canvasView.onTouch = { [weak newSession] action, x, y in
                newSession?.sendTouch(action: action, x: x, y: y)
            }
            canvasView.onMouse = { [weak newSession] action, x, y, delta in
                newSession?.sendMouse(action: action, x: x, y: y, scrollDelta: delta)
            }
            canvasView.onCommand = { [weak newSession] cmd, down in
                newSession?.sendCommand(cmd, down: down)
            }
            canvasView.onKey = { [weak newSession] code, meta, down, text in
                newSession?.sendKey(code: code, meta: meta, down: down, text: text)
            }
        } catch {
            updateStatus("连接失败: \(error.localizedDescription)", hidden: false, symbol: "exclamationmark.triangle")
        }
    }

    public func stopSession(completion: (@MainActor @Sendable () -> Void)? = nil) {
        let active = session
        session = nil
        isStreaming = false
        trustLocked = false
        trustAuthenticating = false
        refreshTrustDockButton()
        canvasView.onTouch = nil
        canvasView.onMouse = nil
        canvasView.onCommand = nil
        canvasView.onKey = nil
        renderer.reset()
        guard let active else {
            completion?()
            return
        }
        Task.detached {
            active.stop()
            if let completion {
                await MainActor.run {
                    completion()
                }
            }
        }
    }

    public func windowWillClose(_ notification: Notification) {
        guard !isClosing else { return }
        isClosing = true
        stopSession { [weak self] in
            self?.onClose()
        }
    }

    public override func close() {
        guard !isClosing else { return }
        if window?.isVisible == true {
            super.close()
        } else {
            isClosing = true
            stopSession { [weak self] in
                self?.onClose()
            }
        }
    }

    private func handleState(_ state: MirrorStateEvent) {
        switch state {
        case .connecting:
            isStreaming = false
            updateStatus("正在建立加密连接…", hidden: false, symbol: "antenna.radiowaves.left.and.right")
        case .awaitingPhoneConfirmation:
            isStreaming = false
            updateStatus("请在手机上解锁并点击「允许」开启投屏", hidden: false, symbol: "iphone.radiowaves.left.and.right")
        case let .configured(_, _, width, height, _, _):
            isStreaming = false
            if width > 0 && height > 0 {
                let sz = CGSize(width: CGFloat(width), height: CGFloat(height))
                canvasView.phoneSize = sz
                window?.contentAspectRatio = sz
            }
            updateStatus("手机已就绪，正在拉取视频流…", hidden: false, symbol: "video")
        case let .streaming(width, height, codec):
            isStreaming = true
            if width > 0 && height > 0 {
                let sz = CGSize(width: CGFloat(width), height: CGFloat(height))
                canvasView.phoneSize = sz
                window?.contentAspectRatio = sz
            }
            if trustLocked {
                updateTrustStatusPill(message: nil)
            } else {
                updateStatus("\(codec.uppercased()) · \(width)×\(height)", hidden: true)
            }
        case let .trustStatus(locked, bound, enableStatus, authenticating, message):
            trustLocked = locked
            trustBound = bound
            trustEnableStatus = enableStatus
            trustAuthenticating = authenticating
            refreshTrustDockButton()
            if locked || authenticating || !message.isEmpty {
                updateTrustStatusPill(message: message.isEmpty ? nil : message)
            } else if isStreaming {
                updateStatus("", hidden: true)
            }
        case let .stopped(reason):
            isStreaming = false
            updateStatus(reason == "stopped" ? "投屏已断开" : "连接结束: \(reason)", hidden: false, symbol: "xmark.circle")
        }
    }

    private func updateTrustStatusPill(message: String?) {
        if trustAuthenticating {
            updateStatus(
                message ?? "正在验证 Mac 触控 ID…",
                hidden: false,
                symbol: "touchid"
            )
            return
        }
        if trustLocked {
            if trustBound {
                updateStatus(
                    message ?? "手机已锁屏，可使用触控 ID 解锁",
                    hidden: false,
                    showTrustAction: true,
                    actionTitle: "使用触控 ID 解锁",
                    symbol: "touchid"
                )
            } else {
                updateStatus(
                    message ?? "手机已锁屏，绑定后可用触控 ID 解锁",
                    hidden: false,
                    showTrustAction: true,
                    actionTitle: "绑定触控 ID 解锁",
                    symbol: "lock.shield"
                )
            }
            return
        }
        if let message, !message.isEmpty {
            updateStatus(message, hidden: false, symbol: "touchid")
        }
    }

    private func updateStatus(
        _ text: String,
        hidden: Bool,
        showTrustAction: Bool = false,
        actionTitle: String? = nil,
        symbol: String? = nil
    ) {
        statusLabel.stringValue = text
        if let symbol {
            statusIconView.image = NSImage(systemSymbolName: symbol, accessibilityDescription: text)
            statusIconView.isHidden = false
        } else {
            statusIconView.isHidden = true
        }
        if let actionTitle {
            trustActionButton.title = actionTitle
        }
        trustActionButton.isHidden = !showTrustAction
        trustActionButton.isEnabled = !trustAuthenticating
        statusPill.isHidden = hidden
    }

    private func makeGlassContainer(with stack: NSView, cornerRadius: CGFloat, tint: NSColor? = nil) -> NSView {
        #if compiler(>=6.2)
        if #available(macOS 26.0, *) {
            let glass = NSGlassEffectView()
            glass.style = .regular
            glass.cornerRadius = cornerRadius
            if let tint {
                glass.tintColor = tint
            }
            glass.contentView = stack
            return glass
        }
        #endif
        let fx = NSVisualEffectView()
        fx.material = .hudWindow
        fx.blendingMode = .withinWindow
        fx.state = .active
        fx.wantsLayer = true
        fx.layer?.cornerRadius = cornerRadius
        fx.layer?.masksToBounds = true
        fx.addSubview(stack)
        return fx
    }

    private func setupUI(in window: NSWindow) {
        let root = NSView()
        root.wantsLayer = true
        root.layer?.backgroundColor = NSColor.black.cgColor

        let backBtn = makeNavButton(symbol: "chevron.backward", tooltip: "返回 (Esc)") { [weak self] in
            self?.session?.sendCommand(.back, down: true)
            self?.session?.sendCommand(.back, down: false)
        }
        let homeBtn = makeNavButton(symbol: "circle", tooltip: "主页") { [weak self] in
            self?.session?.sendCommand(.home, down: true)
            self?.session?.sendCommand(.home, down: false)
        }
        let menuBtn = makeNavButton(symbol: "square.stack", tooltip: "最近任务") { [weak self] in
            self?.session?.sendCommand(.menu, down: true)
            self?.session?.sendCommand(.menu, down: false)
        }
        configureTrustButton()
        configurePinButton()
        let closeBtn = makeNavButton(symbol: "xmark.circle", tooltip: "断开并关闭") { [weak self] in
            self?.window?.close()
        }

        let stack = NSStackView(views: [backBtn, homeBtn, menuBtn, trustButton, pinButton, closeBtn])
        stack.orientation = .horizontal
        stack.distribution = .fillEqually
        stack.spacing = 6
        stack.translatesAutoresizingMaskIntoConstraints = false
        let toolbar = makeGlassContainer(with: stack, cornerRadius: 21)

        statusIconView.symbolConfiguration = NSImage.SymbolConfiguration(pointSize: 13, weight: .semibold)
        statusIconView.contentTintColor = .white
        statusIconView.isHidden = true
        statusIconView.translatesAutoresizingMaskIntoConstraints = false

        statusLabel.font = .systemFont(ofSize: 12, weight: .medium)
        statusLabel.textColor = .white
        statusLabel.alignment = .center
        statusLabel.lineBreakMode = .byWordWrapping
        statusLabel.maximumNumberOfLines = 2
        statusLabel.translatesAutoresizingMaskIntoConstraints = false

        let topRow = NSStackView(views: [statusIconView, statusLabel])
        topRow.orientation = .horizontal
        topRow.alignment = .centerY
        topRow.spacing = 7
        topRow.translatesAutoresizingMaskIntoConstraints = false

        trustActionButton.bezelStyle = .rounded
        #if compiler(>=6.2)
        if #available(macOS 26.0, *) {
            trustActionButton.bezelStyle = .glass
        }
        #endif
        trustActionButton.title = "使用触控 ID 解锁"
        trustActionButton.image = NSImage(systemSymbolName: "touchid", accessibilityDescription: "触控 ID")
        trustActionButton.imagePosition = .imageLeading
        trustActionButton.contentTintColor = .white
        trustActionButton.font = .systemFont(ofSize: 12, weight: .semibold)
        trustActionButton.target = self
        trustActionButton.action = #selector(triggerTrustAction)
        trustActionButton.isHidden = true
        trustActionButton.translatesAutoresizingMaskIntoConstraints = false

        let statusStack = NSStackView(views: [topRow, trustActionButton])
        statusStack.orientation = .vertical
        statusStack.alignment = .centerX
        statusStack.spacing = 8
        statusStack.translatesAutoresizingMaskIntoConstraints = false

        statusPill = makeGlassContainer(
            with: statusStack,
            cornerRadius: 18,
            tint: NSColor.black.withAlphaComponent(0.35)
        )
        statusPill.translatesAutoresizingMaskIntoConstraints = false

        canvasView.translatesAutoresizingMaskIntoConstraints = false
        toolbar.translatesAutoresizingMaskIntoConstraints = false
        root.addSubview(canvasView)
        root.addSubview(statusPill)
        root.addSubview(toolbar)

        NSLayoutConstraint.activate([
            canvasView.topAnchor.constraint(equalTo: root.topAnchor),
            canvasView.leadingAnchor.constraint(equalTo: root.leadingAnchor),
            canvasView.trailingAnchor.constraint(equalTo: root.trailingAnchor),
            canvasView.bottomAnchor.constraint(equalTo: root.bottomAnchor),

            toolbar.leadingAnchor.constraint(equalTo: root.leadingAnchor, constant: 14),
            toolbar.trailingAnchor.constraint(equalTo: root.trailingAnchor, constant: -14),
            toolbar.bottomAnchor.constraint(equalTo: root.bottomAnchor, constant: -10),
            toolbar.heightAnchor.constraint(equalToConstant: 42),

            stack.leadingAnchor.constraint(equalTo: toolbar.leadingAnchor, constant: 12),
            stack.trailingAnchor.constraint(equalTo: toolbar.trailingAnchor, constant: -12),
            stack.centerYAnchor.constraint(equalTo: toolbar.centerYAnchor),

            statusPill.centerXAnchor.constraint(equalTo: canvasView.centerXAnchor),
            statusPill.centerYAnchor.constraint(equalTo: canvasView.centerYAnchor, constant: -24),
            statusPill.widthAnchor.constraint(lessThanOrEqualTo: canvasView.widthAnchor, constant: -36),

            statusStack.topAnchor.constraint(equalTo: statusPill.topAnchor, constant: 10),
            statusStack.bottomAnchor.constraint(equalTo: statusPill.bottomAnchor, constant: -10),
            statusStack.leadingAnchor.constraint(equalTo: statusPill.leadingAnchor, constant: 14),
            statusStack.trailingAnchor.constraint(equalTo: statusPill.trailingAnchor, constant: -14),
        ])

        window.contentView = root
    }

    private func configureTrustButton() {
        trustButton.bezelStyle = .accessoryBarAction
        trustButton.isBordered = false
        trustButton.image = NSImage(systemSymbolName: "touchid", accessibilityDescription: "触控 ID 解锁")
        trustButton.target = self
        trustButton.action = #selector(triggerTrustAction)
        refreshTrustDockButton()
    }

    private func refreshTrustDockButton() {
        trustButton.isEnabled = session != nil && !trustAuthenticating
        if trustAuthenticating {
            trustButton.contentTintColor = .systemBlue
        } else if trustBound {
            trustButton.contentTintColor = .systemGreen
        } else {
            trustButton.contentTintColor = .secondaryLabelColor
        }
        trustButton.toolTip = trustBound ? "使用 Mac 触控 ID 解锁手机" : "绑定 Mac 触控 ID 跨端解锁"
    }

    @objc private func triggerTrustAction() {
        session?.sendTrustAction(bind: !trustBound, unlockUI: true)
    }

    private func configurePinButton() {
        pinButton.bezelStyle = .accessoryBarAction
        pinButton.isBordered = false
        pinButton.image = NSImage(systemSymbolName: "pin", accessibilityDescription: "置顶")
        pinButton.contentTintColor = .secondaryLabelColor
        pinButton.toolTip = "窗口置顶"
        pinButton.target = self
        pinButton.action = #selector(togglePin)
    }

    @objc private func togglePin() {
        isPinned.toggle()
        window?.level = isPinned ? .floating : .normal
        pinButton.image = NSImage(
            systemSymbolName: isPinned ? "pin.fill" : "pin",
            accessibilityDescription: "置顶"
        )
        pinButton.contentTintColor = isPinned ? .controlAccentColor : .secondaryLabelColor
    }

    private func makeNavButton(
        symbol: String,
        tooltip: String,
        action: @escaping @MainActor () -> Void
    ) -> NSButton {
        let btn = ActionButton(actionBlock: action)
        btn.bezelStyle = .accessoryBarAction
        btn.isBordered = false
        btn.image = NSImage(systemSymbolName: symbol, accessibilityDescription: tooltip)
        btn.contentTintColor = .labelColor
        btn.toolTip = tooltip
        return btn
    }
}

@MainActor
private final class ActionButton: NSButton {
    private let actionBlock: @MainActor () -> Void

    init(actionBlock: @escaping @MainActor () -> Void) {
        self.actionBlock = actionBlock
        super.init(frame: .zero)
        target = self
        action = #selector(handleTap)
    }

    required init?(coder: NSCoder) {
        fatalError("init(coder:) has not been implemented")
    }

    @objc private func handleTap() {
        actionBlock()
    }
}
