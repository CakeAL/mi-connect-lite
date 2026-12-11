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
private final class MirrorCanvasNSView: NSView, @preconcurrency NSTextInputClient {
    let displayLayer = AVSampleBufferDisplayLayer()
    var phoneSize = CGSize(width: 1080, height: 2400)
    var onTouch: ((MirrorTouchAction, Int32, Int32) -> Void)?
    var onTouchFrame: ((UInt32, [MirrorTouchPoint]) -> Void)?
    var onMouse: ((MirrorMouseAction, Int32, Int32, Int32) -> Void)?
    var onCommand: ((MirrorCommandType, Bool) -> Void)?
    var onKey: ((Int32, Int32, Bool, String?) -> Void)?
    var onCloseWindow: (() -> Void)?

    private var markedText = NSMutableAttributedString()
    private var markedRangeStorage = NSRange(location: NSNotFound, length: 0)
    private var selectedRangeStorage = NSRange(location: 0, length: 0)
    private var lastClickPointInView: NSPoint?
    private var mousePoint: MirrorTouchPoint?
    private var trackpadPoint: NSPoint?
    private var lastTrackpadTouch: MirrorTouchPoint?
    private var wheelRemainder = NSPoint.zero
    private var directTouches: [(touch: NSTouch, point: MirrorTouchPoint)] = []

    override var acceptsFirstResponder: Bool { true }
    override var mouseDownCanMoveWindow: Bool { false }
    override var preservesContentDuringLiveResize: Bool { true }

    override init(frame frameRect: NSRect) {
        super.init(frame: frameRect)
        allowedTouchTypes = [.direct]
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

    private var videoRect: NSRect {
        guard phoneSize.width > 0, phoneSize.height > 0, bounds.width > 0, bounds.height > 0 else {
            return .zero
        }
        let videoAspect = phoneSize.width / phoneSize.height
        let viewAspect = bounds.width / bounds.height
        if viewAspect > videoAspect {
            let h = bounds.height
            let w = h * videoAspect
            return NSRect(x: bounds.midX - w / 2, y: bounds.minY, width: w, height: h)
        } else {
            let w = bounds.width
            let h = w / videoAspect
            return NSRect(x: bounds.minX, y: bounds.midY - h / 2, width: w, height: h)
        }
    }

    private func phonePoint(_ pt: NSPoint, id: Int32 = 0) -> MirrorTouchPoint? {
        let contentRect = videoRect
        guard !contentRect.isEmpty else { return nil }
        let normX = min(max((pt.x - contentRect.minX) / contentRect.width, 0), 1)
        // AppKit Y=0 is bottom; Android Y=0 is top.
        let normY = min(max(1.0 - (pt.y - contentRect.minY) / contentRect.height, 0), 1)
        return MirrorTouchPoint(
            id: id,
            x: Int32(min((normX * phoneSize.width).rounded(), phoneSize.width - 1)),
            y: Int32(min((normY * phoneSize.height).rounded(), phoneSize.height - 1))
        )
    }

    override func mouseDown(with event: NSEvent) {
        guard directTouches.isEmpty, mousePoint == nil else { return }
        finishTrackpadTouch(.cancel)
        window?.makeFirstResponder(self)
        let location = convert(event.locationInWindow, from: nil)
        guard let point = phonePoint(location) else { return }
        lastClickPointInView = location
        mousePoint = point
        onTouch?(.down, point.x, point.y)
    }

    override func mouseDragged(with event: NSEvent) {
        guard mousePoint != nil, let point = phonePoint(convert(event.locationInWindow, from: nil)) else { return }
        mousePoint = point
        onTouch?(.move, point.x, point.y)
    }

    override func mouseUp(with event: NSEvent) {
        guard let previous = mousePoint else { return }
        let point = phonePoint(convert(event.locationInWindow, from: nil)) ?? previous
        mousePoint = nil
        onTouch?(.up, point.x, point.y)
    }

    override func rightMouseDown(with event: NSEvent) {
        onCommand?(.back, true)
    }

    override func rightMouseUp(with event: NSEvent) {
        onCommand?(.back, false)
    }

    override func scrollWheel(with event: NSEvent) {
        guard mousePoint == nil, directTouches.isEmpty else { return }
        let location = convert(event.locationInWindow, from: nil)
        if event.hasPreciseScrollingDeltas && (!event.phase.isEmpty || !event.momentumPhase.isEmpty) {
            handleTrackpadScroll(event, location: location)
            return
        }
        guard let point = phonePoint(location) else { return }
        wheelRemainder.x += event.scrollingDeltaX
        wheelRemainder.y += event.scrollingDeltaY
        let dx = Int32(wheelRemainder.x.rounded(.towardZero))
        let dy = Int32(wheelRemainder.y.rounded(.towardZero))
        wheelRemainder.x -= CGFloat(dx)
        wheelRemainder.y -= CGFloat(dy)
        if dx != 0 {
            onMouse?(dx > 0 ? .wheelLeft : .wheelRight, point.x, point.y, dx)
        }
        if dy != 0 {
            onMouse?(dy > 0 ? .wheelForward : .wheelBackward, point.x, point.y, dy)
        }
    }

    private func handleTrackpadScroll(_ event: NSEvent, location: NSPoint) {
        guard event.momentumPhase.isEmpty, !event.phase.contains(.mayBegin) else { return }
        if event.phase.contains(.cancelled) {
            finishTrackpadTouch(.cancel)
            return
        }
        if event.phase.contains(.began) {
            finishTrackpadTouch(.cancel)
        }
        let direction: CGFloat = event.isDirectionInvertedFromDevice ? -1 : 1
        let dx = -event.scrollingDeltaX * direction
        let dy = event.scrollingDeltaY * direction
        if dx != 0 || dy != 0 {
            let rect = videoRect
            var position = trackpadPoint ?? location
            if lastTrackpadTouch == nil, rect.contains(position), let point = phonePoint(position) {
                lastTrackpadTouch = point
                onTouch?(.down, point.x, point.y)
            }
            if let previous = lastTrackpadTouch {
                position.x = min(max(position.x + dx, rect.minX), rect.maxX)
                position.y = min(max(position.y + dy, rect.minY), rect.maxY)
                trackpadPoint = position
                if let point = phonePoint(position), point.x != previous.x || point.y != previous.y {
                    lastTrackpadTouch = point
                    onTouch?(.move, point.x, point.y)
                }
            }
        }
        if event.phase.contains(.ended) {
            finishTrackpadTouch(.up)
        }
    }

    private func finishTrackpadTouch(_ action: MirrorTouchAction) {
        if let point = lastTrackpadTouch {
            onTouch?(action, point.x, point.y)
        }
        lastTrackpadTouch = nil
        trackpadPoint = nil
    }

    override func touchesBegan(with event: NSEvent) {
        updateDirectTouchLocations(event)
        for touch in event.touches(matching: .began, in: self) where touch.type == .direct {
            let location = touch.location(in: self)
            guard videoRect.contains(location), directTouchIndex(touch) == nil,
                  let id = (0..<32).first(where: { candidate in
                      !directTouches.contains(where: { $0.point.id == candidate })
                  }),
                  let point = phonePoint(location, id: id)
            else { continue }

            if directTouches.isEmpty {
                cancelPointerInput()
                window?.makeFirstResponder(self)
                lastClickPointInView = location
            }
            let index = UInt32(directTouches.count)
            directTouches.append((touch, point))
            sendDirectTouchAction(index == 0 ? 0 : 5 | (index << 8))
        }
    }

    override func touchesMoved(with event: NSEvent) {
        guard !directTouches.isEmpty, updateDirectTouchLocations(event) else { return }
        sendDirectTouchAction(2)
    }

    override func touchesEnded(with event: NSEvent) {
        updateDirectTouchLocations(event)
        for touch in event.touches(matching: .ended, in: self) where touch.type == .direct {
            guard let index = directTouchIndex(touch) else { continue }
            sendDirectTouchAction(directTouches.count == 1 ? 1 : 6 | (UInt32(index) << 8))
            directTouches.remove(at: index)
        }
    }

    override func touchesCancelled(with event: NSEvent) {
        guard !directTouches.isEmpty else { return }
        updateDirectTouchLocations(event)
        sendDirectTouchAction(3)
        directTouches.removeAll()
    }

    private func directTouchIndex(_ touch: NSTouch) -> Int? {
        directTouches.firstIndex { $0.touch.identity.isEqual(touch.identity) }
    }

    @discardableResult
    private func updateDirectTouchLocations(_ event: NSEvent) -> Bool {
        var moved = false
        for touch in event.touches(matching: .any, in: self) where touch.type == .direct {
            guard let index = directTouchIndex(touch),
                  let point = phonePoint(touch.location(in: self), id: directTouches[index].point.id)
            else { continue }
            let previous = directTouches[index].point
            moved = moved || previous.x != point.x || previous.y != point.y
            directTouches[index].point = point
        }
        return moved
    }

    private func sendDirectTouchAction(_ action: UInt32) {
        onTouchFrame?(action, directTouches.map(\.point))
    }

    func cancelPointerInput() {
        if let point = mousePoint {
            onTouch?(.cancel, point.x, point.y)
            mousePoint = nil
        }
        finishTrackpadTouch(.cancel)
        if !directTouches.isEmpty {
            sendDirectTouchAction(3)
            directTouches.removeAll()
        }
        wheelRemainder = .zero
    }

    override func performKeyEquivalent(with event: NSEvent) -> Bool {
        guard window?.firstResponder === self, !hasMarkedText() else {
            return super.performKeyEquivalent(with: event)
        }
        let mods = event.modifierFlags.intersection(.deviceIndependentFlagsMask)
        guard mods.contains(.command), !mods.contains(.control), !mods.contains(.option) else {
            return super.performKeyEquivalent(with: event)
        }
        switch event.charactersIgnoringModifiers?.lowercased() {
        case "v":
            if let text = NSPasteboard.general.string(forType: .string), !text.isEmpty {
                onKey?(0, 0, true, text)
                return true
            }
            return false
        case "c":
            sendAndroidKeyTap(code: 31, meta: 0x3000)
            return true
        case "x":
            sendAndroidKeyTap(code: 52, meta: 0x3000)
            return true
        case "a":
            sendAndroidKeyTap(code: 29, meta: 0x3000)
            return true
        case "z":
            sendAndroidKeyTap(code: 54, meta: 0x3000)
            return true
        case "w":
            onCloseWindow?()
            return true
        default:
            return super.performKeyEquivalent(with: event)
        }
    }

    override func keyDown(with event: NSEvent) {
        interpretKeyEvents([event])
    }

    private func sendAndroidKeyTap(code: Int32, meta: Int32 = 0) {
        onKey?(code, meta, true, nil)
        onKey?(code, meta, false, nil)
    }

    // MARK: - NSTextInputClient

    func insertText(_ string: Any, replacementRange: NSRange) {
        let resolved: String
        if let attr = string as? NSAttributedString {
            resolved = attr.string
        } else if let str = string as? String {
            resolved = str
        } else {
            return
        }
        markedText = NSMutableAttributedString()
        markedRangeStorage = NSRange(location: NSNotFound, length: 0)
        selectedRangeStorage = NSRange(location: 0, length: 0)
        guard !resolved.isEmpty else { return }
        onKey?(0, 0, true, resolved)
    }

    func setMarkedText(_ string: Any, selectedRange: NSRange, replacementRange: NSRange) {
        if let attr = string as? NSAttributedString {
            markedText = NSMutableAttributedString(attributedString: attr)
        } else if let str = string as? String {
            markedText = NSMutableAttributedString(string: str)
        } else {
            markedText = NSMutableAttributedString()
        }
        markedRangeStorage = markedText.length > 0
            ? NSRange(location: 0, length: markedText.length)
            : NSRange(location: NSNotFound, length: 0)
        selectedRangeStorage = selectedRange
    }

    func unmarkText() {
        markedText = NSMutableAttributedString()
        markedRangeStorage = NSRange(location: NSNotFound, length: 0)
        selectedRangeStorage = NSRange(location: 0, length: 0)
    }

    func hasMarkedText() -> Bool {
        markedRangeStorage.location != NSNotFound && markedText.length > 0
    }

    func markedRange() -> NSRange {
        markedRangeStorage
    }

    func selectedRange() -> NSRange {
        selectedRangeStorage
    }

    func attributedSubstring(
        forProposedRange range: NSRange,
        actualRange: NSRangePointer?
    ) -> NSAttributedString? {
        nil
    }

    func validAttributesForMarkedText() -> [NSAttributedString.Key] {
        [.underlineStyle, .foregroundColor]
    }

    func firstRect(forCharacterRange range: NSRange, actualRange: NSRangePointer?) -> NSRect {
        guard let window else { return .zero }
        let anchor = lastClickPointInView ?? NSPoint(x: bounds.midX, y: max(24, bounds.minY + 36))
        let localRect = NSRect(x: anchor.x, y: anchor.y, width: 1, height: 18)
        let inWindow = convert(localRect, to: nil)
        return window.convertToScreen(inWindow)
    }

    func characterIndex(for point: NSPoint) -> Int {
        NSNotFound
    }

    override func doCommand(by selector: Selector) {
        switch selector {
        case #selector(insertNewline(_:)), #selector(insertNewlineIgnoringFieldEditor(_:)):
            sendAndroidKeyTap(code: 66)
        case #selector(deleteBackward(_:)):
            sendAndroidKeyTap(code: 67)
        case #selector(deleteForward(_:)):
            sendAndroidKeyTap(code: 112)
        case #selector(insertTab(_:)):
            sendAndroidKeyTap(code: 61)
        case #selector(insertBacktab(_:)):
            sendAndroidKeyTap(code: 61, meta: 1)
        case #selector(moveLeft(_:)):
            sendAndroidKeyTap(code: 21)
        case #selector(moveRight(_:)):
            sendAndroidKeyTap(code: 22)
        case #selector(moveUp(_:)):
            sendAndroidKeyTap(code: 19)
        case #selector(moveDown(_:)):
            sendAndroidKeyTap(code: 20)
        case #selector(moveToBeginningOfLine(_:)), #selector(moveToBeginningOfDocument(_:)):
            sendAndroidKeyTap(code: 122)
        case #selector(moveToEndOfLine(_:)), #selector(moveToEndOfDocument(_:)):
            sendAndroidKeyTap(code: 123)
        case #selector(scrollPageUp(_:)), #selector(pageUp(_:)):
            sendAndroidKeyTap(code: 92)
        case #selector(scrollPageDown(_:)), #selector(pageDown(_:)):
            sendAndroidKeyTap(code: 93)
        case #selector(cancelOperation(_:)):
            onCommand?(.back, true)
            onCommand?(.back, false)
        default:
            break
        }
    }
}

public enum MirrorWindowLayout {
    public static let topBarHeight: CGFloat = 28
    public static let bottomDockAreaHeight: CGFloat = 54

    public static var chromeVerticalHeight: CGFloat {
        topBarHeight + bottomDockAreaHeight
    }

    public static func fittedContentSize(
        forPhoneSize phoneSize: CGSize,
        currentContentHeight: CGFloat? = nil,
        visibleFrame: NSRect
    ) -> NSSize {
        let aspect = max(0.25, min(4.0, phoneSize.width / max(1, phoneSize.height)))
        let maxCanvasH = max(360, (visibleFrame.height * 0.86) - chromeVerticalHeight)
        let maxCanvasW = max(240, visibleFrame.width * 0.86)
        let preferredCanvasH = currentContentHeight.map { max(360, $0 - chromeVerticalHeight) } ?? 720
        var canvasH = min(maxCanvasH, max(360, preferredCanvasH))
        var canvasW = canvasH * aspect
        if canvasW > maxCanvasW {
            let scale = maxCanvasW / canvasW
            canvasW *= scale
            canvasH *= scale
        }
        return NSSize(
            width: max(220, canvasW.rounded()),
            height: (canvasH + chromeVerticalHeight).rounded()
        )
    }

    public static func aspectLockedContentSize(
        forProposedContentSize proposed: NSSize,
        phoneSize: CGSize,
        preferWidth: Bool = false
    ) -> NSSize {
        let aspect = max(0.25, min(4.0, phoneSize.width / max(1, phoneSize.height)))
        let canvasH: CGFloat
        if preferWidth {
            let canvasW = max(220, proposed.width)
            canvasH = max(320, (canvasW / aspect).rounded())
        } else {
            canvasH = max(320, proposed.height - chromeVerticalHeight)
        }
        let canvasW = max(220, (canvasH * aspect).rounded())
        return NSSize(width: canvasW, height: (canvasH + chromeVerticalHeight).rounded())
    }
}

/// Phone mirror window powered by Rust `mc_mirror` + VideoToolbox, hosted inside
/// the on-demand `MiConnectMirror` helper executable so closing releases 100% of resources.
@MainActor
public final class MirrorWindowController: NSWindowController, NSWindowDelegate {
    private let peerLabel: String
    private let canvasView = MirrorCanvasNSView()
    private let renderer: MirrorVideoRenderer
    private let titleLabel = NSTextField(labelWithString: "")
    private let statusIconView = NSImageView()
    private let statusLabel = NSTextField(labelWithString: "正在连接秒享桌面…")
    private let trustActionButton = NSButton()
    private var statusPill = NSView()
    private let trustButton = NSButton()
    private let pinButton = NSButton()
    private var session: ManagedMirrorSession?
    private var isPinned = false
    private var isClosing = false
    private var isStoppingSession = false
    private var isStreaming = false
    private var trustLocked = false
    private var trustBound = false
    private var trustEnableStatus: UInt32 = 0
    private var trustAuthenticating = false
    private var lastFittedPhoneSize: CGSize = .zero
    private var liveResizePreferWidth: Bool?
    private var statusAutoHideWorkItem: DispatchWorkItem?
    private let onClose: () -> Void

    public init(peerLabel: String, onClose: @escaping () -> Void) {
        self.peerLabel = peerLabel
        self.renderer = MirrorVideoRenderer(displayLayer: canvasView.displayLayer)
        self.onClose = onClose

        let visible = NSScreen.main?.visibleFrame ?? NSRect(x: 0, y: 0, width: 1440, height: 900)
        let initialSize = MirrorWindowLayout.fittedContentSize(
            forPhoneSize: CGSize(width: 9, height: 20),
            visibleFrame: visible
        )
        let window = NSWindow(
            contentRect: NSRect(origin: .zero, size: initialSize),
            styleMask: [.titled, .closable, .miniaturizable, .resizable, .fullSizeContentView],
            backing: .buffered,
            defer: false
        )
        window.title = "妙享桌面 · \(peerLabel)"
        window.titlebarAppearsTransparent = true
        window.titleVisibility = .hidden
        window.isMovableByWindowBackground = true
        window.isOpaque = true
        window.backgroundColor = .windowBackgroundColor
        window.isReleasedWhenClosed = false
        window.minSize = NSSize(width: 240, height: 420 + MirrorWindowLayout.chromeVerticalHeight)
        window.center()

        super.init(window: window)
        window.delegate = self
        canvasView.onCloseWindow = { [weak self] in
            self?.window?.close()
        }
        setupUI(in: window)
    }

    required init?(coder: NSCoder) {
        fatalError("init(coder:) has not been implemented")
    }

    public var hasPendingTeardown: Bool {
        session != nil || isStoppingSession
    }

    public func focusCanvas() {
        window?.makeFirstResponder(canvasView)
    }

    public func bringToFront() {
        guard let window, !isClosing else { return }
        NSApp.activate(ignoringOtherApps: true)
        if !isPinned {
            window.level = .floating
        }
        window.makeKeyAndOrderFront(nil)
        window.orderFrontRegardless()
        if !isPinned {
            DispatchQueue.main.asyncAfter(deadline: .now() + 0.1) { [weak self] in
                guard let self, !self.isPinned, !self.isClosing else { return }
                self.window?.level = .normal
            }
        }
        focusCanvas()
    }

    public func windowDidBecomeKey(_ notification: Notification) {
        focusCanvas()
    }

    public func windowWillStartLiveResize(_ notification: Notification) {
        liveResizePreferWidth = nil
    }

    public func windowDidEndLiveResize(_ notification: Notification) {
        liveResizePreferWidth = nil
    }

    public func windowWillResize(_ sender: NSWindow, to frameSize: NSSize) -> NSSize {
        let proposedContent = sender.contentRect(forFrameRect: NSRect(origin: .zero, size: frameSize)).size
        let currentFrame = sender.frame
        let preferWidth: Bool
        if let locked = liveResizePreferWidth {
            preferWidth = locked
        } else {
            let dw = abs(frameSize.width - currentFrame.width)
            let dh = abs(frameSize.height - currentFrame.height)
            if dw >= 1.0 || dh >= 1.0 {
                let computed = (dh < 1.0) || (dw > dh * 1.5)
                liveResizePreferWidth = computed
                preferWidth = computed
            } else {
                preferWidth = false
            }
        }
        let lockedContent = MirrorWindowLayout.aspectLockedContentSize(
            forProposedContentSize: proposedContent,
            phoneSize: canvasView.phoneSize,
            preferWidth: preferWidth
        )
        return sender.frameRect(forContentRect: NSRect(origin: .zero, size: lockedContent)).size
    }

    private func fitWindowToPhoneSize(_ size: CGSize, animated: Bool) {
        guard size.width > 0, size.height > 0, size != lastFittedPhoneSize else { return }
        guard let window, !window.inLiveResize else { return }
        lastFittedPhoneSize = size

        let visible = (window.screen ?? NSScreen.main)?.visibleFrame
            ?? NSRect(x: 0, y: 0, width: 1440, height: 900)
        let currentContentHeight = window.contentLayoutRect.height > 0 ? window.contentLayoutRect.height : nil
        let targetContentSize = MirrorWindowLayout.fittedContentSize(
            forPhoneSize: size,
            currentContentHeight: currentContentHeight,
            visibleFrame: visible
        )
        let oldFrame = window.frame
        var newFrame = window.frameRect(forContentRect: NSRect(origin: .zero, size: targetContentSize))
        newFrame.origin.x = (oldFrame.midX - newFrame.width * 0.5).rounded()
        newFrame.origin.y = (oldFrame.maxY - newFrame.height).rounded()
        if newFrame.maxX > visible.maxX {
            newFrame.origin.x = visible.maxX - newFrame.width
        }
        if newFrame.minX < visible.minX {
            newFrame.origin.x = visible.minX
        }
        if newFrame.minY < visible.minY {
            newFrame.origin.y = visible.minY
        }
        if newFrame.maxY > visible.maxY {
            newFrame.origin.y = visible.maxY - newFrame.height
        }
        window.setFrame(newFrame, display: true, animate: animated)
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
            canvasView.onTouchFrame = { [weak newSession] action, points in
                newSession?.sendTouchFrame(action: action, points: points)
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
        canvasView.cancelPointerInput()
        canvasView.onTouch = nil
        canvasView.onTouchFrame = nil
        canvasView.onMouse = nil
        canvasView.onCommand = nil
        canvasView.onKey = nil
        renderer.reset()
        guard let active else {
            completion?()
            return
        }
        isStoppingSession = true
        Task.detached {
            active.stop()
            await MainActor.run { [weak self] in
                self?.isStoppingSession = false
                completion?()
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
                fitWindowToPhoneSize(sz, animated: true)
            }
            updateStatus("手机已就绪，正在拉取视频流…", hidden: false, symbol: "video")
        case let .streaming(width, height, codec):
            isStreaming = true
            if width > 0 && height > 0 {
                let sz = CGSize(width: CGFloat(width), height: CGFloat(height))
                canvasView.phoneSize = sz
                fitWindowToPhoneSize(sz, animated: true)
            }
            if trustLocked || trustAuthenticating {
                updateTrustStatusPill(message: nil)
            } else {
                statusAutoHideWorkItem?.cancel()
                updateStatus("\(codec.uppercased()) · \(width)×\(height)", hidden: true)
            }
        case let .trustStatus(locked, bound, enableStatus, authenticating, message):
            let wasLocked = trustLocked
            let wasAuthenticating = trustAuthenticating
            trustLocked = locked
            trustBound = bound
            trustEnableStatus = enableStatus
            trustAuthenticating = authenticating
            refreshTrustDockButton()
            statusAutoHideWorkItem?.cancel()
            if (wasLocked && !locked) || (wasAuthenticating && !authenticating) {
                bringToFront()
            }
            if locked || authenticating {
                updateTrustStatusPill(message: message.isEmpty ? nil : message)
            } else if !message.isEmpty {
                updateTrustStatusPill(message: message)
                if isStreaming {
                    let hideWork = DispatchWorkItem { [weak self] in
                        guard let self, !self.trustLocked, !self.trustAuthenticating, self.isStreaming else {
                            return
                        }
                        self.updateStatus("", hidden: true)
                    }
                    statusAutoHideWorkItem = hideWork
                    DispatchQueue.main.asyncAfter(deadline: .now() + 2.5, execute: hideWork)
                }
            } else if isStreaming {
                updateStatus("", hidden: true)
            }
        case let .trustAuthRequest(requestId, operation, _, payloadHex):
            handleTrustAuthRequest(
                requestId: requestId,
                operation: operation,
                payloadHex: payloadHex
            )
        case let .stopped(reason):
            isStreaming = false
            canvasView.cancelPointerInput()
            statusAutoHideWorkItem?.cancel()
            updateStatus(reason == "stopped" ? "投屏已断开" : "连接结束: \(reason)", hidden: false, symbol: "xmark.circle")
        }
    }

    public func windowDidResignKey(_ notification: Notification) {
        canvasView.cancelPointerInput()
    }

    private func handleTrustAuthRequest(
        requestId: UInt64,
        operation: String,
        payloadHex: String
    ) {
        guard let activeSession = session else { return }
        let store = TrustKeyStore.default
        let targetName = peerLabel
        print("-> Mirror TrustAuthRequest id=\(requestId) op=\(operation)")

        if operation == "bind" {
            Task.detached {
                do {
                    let pubHex = try store.ensureKeyPairAndExportPublicKeyHex()
                    let cap = store.currentCapability()
                    _ = activeSession.updateTrustCapability(
                        rsaPubPKCS1Hex: pubHex,
                        touchIdAvailable: cap.touchIdAvailable
                    )
                    _ = activeSession.submitTrustResponse(
                        requestId: requestId,
                        ok: true,
                        dataHex: pubHex,
                        errorCode: 0
                    )
                    print("-> Mirror TrustAuthRequest bind key ready id=\(requestId)")
                } catch {
                    print("<- Mirror TrustAuthRequest bind failed id=\(requestId) err=\(error)")
                    _ = activeSession.submitTrustResponse(
                        requestId: requestId,
                        ok: false,
                        dataHex: "",
                        errorCode: 1
                    )
                }
            }
        } else if operation == "auth" {
            Task.detached {
                let reason = "解锁 \(targetName) 以便开启妙享桌面"
                let result = await store.authenticateAndSign(payloadHex: payloadHex, reason: reason)
                switch result {
                case let .success(sigHex):
                    print("-> Mirror TrustAuthRequest TouchID sign ok id=\(requestId)")
                    _ = activeSession.submitTrustResponse(
                        requestId: requestId,
                        ok: true,
                        dataHex: sigHex,
                        errorCode: 0
                    )
                case let .failure(failure):
                    print("<- Mirror TrustAuthRequest TouchID sign failed id=\(requestId) failure=\(failure)")
                    _ = activeSession.submitTrustResponse(
                        requestId: requestId,
                        ok: false,
                        dataHex: "",
                        errorCode: failure.wireErrorCode
                    )
                    if failure == .biometryChanged {
                        let cap = store.currentCapability()
                        _ = activeSession.updateTrustCapability(
                            rsaPubPKCS1Hex: cap.publicKeyPKCS1Hex,
                            touchIdAvailable: cap.touchIdAvailable
                        )
                    }
                }
                await MainActor.run { [weak self] in
                    self?.bringToFront()
                    DispatchQueue.main.asyncAfter(deadline: .now() + 0.25) { [weak self] in
                        self?.bringToFront()
                    }
                }
            }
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

    private func makeGlassContainer(with content: NSView, cornerRadius: CGFloat, tint: NSColor? = nil) -> NSView {
        #if compiler(>=6.2)
        if #available(macOS 26.0, *) {
            let glass = NSGlassEffectView()
            glass.style = .regular
            glass.cornerRadius = cornerRadius
            if let tint {
                glass.tintColor = tint
            }
            glass.contentView = content
            return glass
        }
        #endif
        let fx = NSVisualEffectView()
        fx.material = .hudWindow
        fx.blendingMode = .withinWindow
        fx.state = .active
        if cornerRadius > 0 {
            fx.wantsLayer = true
            fx.layer?.cornerRadius = cornerRadius
            fx.layer?.masksToBounds = true
        }
        fx.addSubview(content)
        return fx
    }

    private func setupUI(in window: NSWindow) {
        let contentHost = NSView()
        contentHost.wantsLayer = true

        let topBar = NSView()
        topBar.translatesAutoresizingMaskIntoConstraints = false
        titleLabel.stringValue = "妙享桌面 · \(peerLabel)"
        titleLabel.font = .systemFont(ofSize: 12, weight: .semibold)
        titleLabel.textColor = .secondaryLabelColor
        titleLabel.alignment = .center
        titleLabel.lineBreakMode = .byTruncatingTail
        titleLabel.translatesAutoresizingMaskIntoConstraints = false
        topBar.addSubview(titleLabel)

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
        let toolbar = makeGlassContainer(with: stack, cornerRadius: 19)
        toolbar.translatesAutoresizingMaskIntoConstraints = false

        let bottomDockTray = NSView()
        bottomDockTray.translatesAutoresizingMaskIntoConstraints = false
        bottomDockTray.addSubview(toolbar)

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
        contentHost.addSubview(topBar)
        contentHost.addSubview(canvasView)
        contentHost.addSubview(bottomDockTray)
        contentHost.addSubview(statusPill)

        let titleCenter = titleLabel.centerXAnchor.constraint(equalTo: topBar.centerXAnchor)
        titleCenter.priority = .defaultHigh

        NSLayoutConstraint.activate([
            topBar.topAnchor.constraint(equalTo: contentHost.topAnchor),
            topBar.leadingAnchor.constraint(equalTo: contentHost.leadingAnchor),
            topBar.trailingAnchor.constraint(equalTo: contentHost.trailingAnchor),
            topBar.heightAnchor.constraint(equalToConstant: MirrorWindowLayout.topBarHeight),

            titleLabel.centerYAnchor.constraint(equalTo: topBar.centerYAnchor),
            titleCenter,
            titleLabel.leadingAnchor.constraint(greaterThanOrEqualTo: topBar.leadingAnchor, constant: 72),
            titleLabel.trailingAnchor.constraint(lessThanOrEqualTo: topBar.trailingAnchor, constant: -16),

            canvasView.topAnchor.constraint(equalTo: topBar.bottomAnchor),
            canvasView.leadingAnchor.constraint(equalTo: contentHost.leadingAnchor),
            canvasView.trailingAnchor.constraint(equalTo: contentHost.trailingAnchor),
            canvasView.bottomAnchor.constraint(equalTo: bottomDockTray.topAnchor),

            bottomDockTray.leadingAnchor.constraint(equalTo: contentHost.leadingAnchor),
            bottomDockTray.trailingAnchor.constraint(equalTo: contentHost.trailingAnchor),
            bottomDockTray.bottomAnchor.constraint(equalTo: contentHost.bottomAnchor),
            bottomDockTray.heightAnchor.constraint(equalToConstant: MirrorWindowLayout.bottomDockAreaHeight),

            toolbar.leadingAnchor.constraint(equalTo: bottomDockTray.leadingAnchor, constant: 10),
            toolbar.trailingAnchor.constraint(equalTo: bottomDockTray.trailingAnchor, constant: -10),
            toolbar.centerYAnchor.constraint(equalTo: bottomDockTray.centerYAnchor),
            toolbar.heightAnchor.constraint(equalToConstant: 38),

            stack.leadingAnchor.constraint(equalTo: toolbar.leadingAnchor, constant: 10),
            stack.trailingAnchor.constraint(equalTo: toolbar.trailingAnchor, constant: -10),
            stack.centerYAnchor.constraint(equalTo: toolbar.centerYAnchor),

            statusPill.centerXAnchor.constraint(equalTo: canvasView.centerXAnchor),
            statusPill.centerYAnchor.constraint(equalTo: canvasView.centerYAnchor),
            statusPill.widthAnchor.constraint(lessThanOrEqualTo: canvasView.widthAnchor, constant: -36),

            statusStack.topAnchor.constraint(equalTo: statusPill.topAnchor, constant: 10),
            statusStack.bottomAnchor.constraint(equalTo: statusPill.bottomAnchor, constant: -10),
            statusStack.leadingAnchor.constraint(equalTo: statusPill.leadingAnchor, constant: 14),
            statusStack.trailingAnchor.constraint(equalTo: statusPill.trailingAnchor, constant: -14),
        ])

        window.contentView = contentHost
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
