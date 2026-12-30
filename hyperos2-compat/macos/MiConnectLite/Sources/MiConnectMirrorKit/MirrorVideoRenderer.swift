import AVFoundation
import CoreMedia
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
        data.withUnsafeBytes { raw in
            let bytes = raw.bindMemory(to: UInt8.self)
            return nalUnitRanges(in: bytes).map { range in
                Data(bytes[range])
            }
        }
    }

    private static func nalUnitRanges(in bytes: UnsafeBufferPointer<UInt8>) -> [Range<Int>] {
        var ranges: [Range<Int>] = []
        var start: Int?
        var index = 0
        while index + 3 <= bytes.count {
            let prefixLength: Int
            if bytes[index] != 0 || bytes[index + 1] != 0 {
                index += 1
                continue
            } else if bytes[index + 2] == 1 {
                prefixLength = 3
            } else if bytes[index + 2] == 0, index + 4 <= bytes.count, bytes[index + 3] == 1 {
                prefixLength = 4
            } else {
                index += 1
                continue
            }
            if let start, start < index {
                ranges.append(start..<index)
            }
            index += prefixLength
            start = index
        }
        if let start, start < bytes.count {
            ranges.append(start..<bytes.count)
        }
        return ranges
    }

    /// Separates H.264/HEVC parameter sets (VPS/SPS/PPS) from frame slices and builds a
    /// 4-byte big-endian length-prefixed AVCC/HVCC sample payload for VideoToolbox.
    public static func parseAccessUnit(_ annexB: Data, codec: MirrorCodec) -> ParsedAccessUnit {
        var vpsList: [Data] = []
        var spsList: [Data] = []
        var ppsList: [Data] = []
        var payload = Data()
        var containsMediaSlice = false
        payload.reserveCapacity(annexB.count)

        annexB.withUnsafeBytes { raw in
            let bytes = raw.bindMemory(to: UInt8.self)
            for range in nalUnitRanges(in: bytes) {
                let header = bytes[range.lowerBound]
                switch codec {
                case .h264:
                    switch header & 0x1F {
                    case 7:
                        spsList.append(Data(bytes[range]))
                        continue
                    case 8:
                        ppsList.append(Data(bytes[range]))
                        continue
                    case 9: continue // AUD
                    case 1...5, 19...21: containsMediaSlice = true
                    default: break
                    }
                case .hevc:
                    switch (header >> 1) & 0x3F {
                    case 32:
                        vpsList.append(Data(bytes[range]))
                        continue
                    case 33:
                        spsList.append(Data(bytes[range]))
                        continue
                    case 34:
                        ppsList.append(Data(bytes[range]))
                        continue
                    case 35: continue // AUD
                    case 0...31: containsMediaSlice = true
                    default: break
                    }
                }

                var lengthBE = UInt32(range.count).bigEndian
                withUnsafeBytes(of: &lengthBE) { payload.append(contentsOf: $0) }
                payload.append(contentsOf: UnsafeBufferPointer(rebasing: bytes[range]))
            }
        }

        return ParsedAccessUnit(
            vpsList: vpsList,
            spsList: spsList,
            ppsList: ppsList,
            samplePayload: payload,
            containsMediaSlice: containsMediaSlice
        )
    }
}

// Decouples Annex-B parsing and VideoToolbox submission onto a dedicated serial
// queue so UDP RTP reception never stalls behind CoreMedia/decoder work.
final class MirrorVideoRenderer: @unchecked Sendable {
    // Keep enough headroom for transient UI/GCD scheduling bursts so we never
    // drop a reference P-frame and stall VideoToolbox until the next IDR.
    private static let maxPendingFrames = 32

    private let queue = DispatchQueue(label: "mcl.mirror.video", qos: .userInteractive)
    private let intake = NSLock()
    private var activeStreamID: UUID?
    private var pendingFrames = 0
    private var droppedSinceKeyframe = false

    private let renderer: AVSampleBufferVideoRenderer
    private var streamID: UUID?

    private var formatDescription: CMVideoFormatDescription?
    private var activeCodec: MirrorCodec?
    private var cachedVps: [Data] = []
    private var cachedSps: [Data] = []
    private var cachedPps: [Data] = []
    private var fallbackFrameIndex: Int64 = 0
    private var decoderBusySince: TimeInterval?
    private var refreshAtNextKeyframe = false
    private var loggedCurrentFailure = false

    @MainActor
    init(displayLayer: AVSampleBufferDisplayLayer) {
        self.renderer = displayLayer.sampleBufferRenderer
    }

    func begin(streamID: UUID) {
        intake.withLock {
            activeStreamID = streamID
            droppedSinceKeyframe = false
        }
        queue.async {
            self.streamID = streamID
            self.loggedCurrentFailure = false
        }
    }

    func refreshAfterUnlock() {
        queue.async {
            self.refreshAtNextKeyframe = true
        }
    }

    func enqueue(annexB: Data, codec: MirrorCodec, pts90kHz: UInt64?, isKeyframe: Bool, streamID: UUID) {
        let (accepted, flushOnThisKeyframe): (Bool, Bool) = intake.withLock {
            guard activeStreamID == streamID else { return (false, false) }
            if isKeyframe {
                let hadDrop = droppedSinceKeyframe
                droppedSinceKeyframe = false
                pendingFrames += 1
                return (true, hadDrop)
            }
            if droppedSinceKeyframe || pendingFrames >= Self.maxPendingFrames {
                droppedSinceKeyframe = true
                return (false, false)
            }
            pendingFrames += 1
            return (true, false)
        }
        guard accepted else { return }

        queue.async {
            defer {
                self.intake.withLock { self.pendingFrames -= 1 }
            }
            if flushOnThisKeyframe {
                self.refreshAtNextKeyframe = true
            }
            self.processFrame(
                annexB: annexB,
                codec: codec,
                pts90kHz: pts90kHz,
                isKeyframe: isKeyframe,
                streamID: streamID
            )
        }
    }

    private func processFrame(
        annexB: Data,
        codec: MirrorCodec,
        pts90kHz: UInt64?,
        isKeyframe: Bool,
        streamID: UUID
    ) {
        guard self.streamID == streamID else { return }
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
        if isKeyframe && refreshAtNextKeyframe {
            renderer.flush(removingDisplayedImage: false)
            refreshAtNextKeyframe = false
            decoderBusySince = nil
            loggedCurrentFailure = false
        } else if renderer.status == .failed {
            if !loggedCurrentFailure {
                loggedCurrentFailure = true
                let errText = renderer.error?.localizedDescription ?? "unknown"
                print("<- MirrorRenderer status=.failed error=\(errText)")
            }
            guard isKeyframe else { return }
            renderer.flush(removingDisplayedImage: false)
            decoderBusySince = nil
            refreshAtNextKeyframe = false
            loggedCurrentFailure = false
        } else if renderer.isReadyForMoreMediaData {
            decoderBusySince = nil
        } else {
            let now = ProcessInfo.processInfo.systemUptime
            let busySince = decoderBusySince ?? now
            decoderBusySince = busySince
            // Even while busy, the next delta frame may be the last update on a static screen.
            // Only discard the decode backlog when an independent frame can replace it.
            if isKeyframe && now - busySince >= 0.10 {
                renderer.flush(removingDisplayedImage: false)
                decoderBusySince = nil
                print("WFD video renderer caught up at a keyframe after sustained backpressure")
            }
        }
        guard let sampleBuffer = makeSampleBuffer(
            payload: parsed.samplePayload,
            formatDescription: formatDescription,
            pts90kHz: pts90kHz
        ) else {
            return
        }

        renderer.enqueue(sampleBuffer)
    }

    func reset() {
        intake.withLock {
            activeStreamID = nil
            droppedSinceKeyframe = false
        }
        queue.async {
            guard self.streamID != nil else { return }
            self.streamID = nil
            self.renderer.flush(removingDisplayedImage: true)
            self.activeCodec = nil
            self.formatDescription = nil
            self.cachedVps = []
            self.cachedSps = []
            self.cachedPps = []
            self.fallbackFrameIndex = 0
            self.decoderBusySince = nil
            self.refreshAtNextKeyframe = false
            self.loggedCurrentFailure = false
        }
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
