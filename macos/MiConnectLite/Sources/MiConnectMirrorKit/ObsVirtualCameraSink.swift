import CoreImage
import CoreMedia
import CoreMediaIO
import CoreVideo
import Foundation
import MiConnectCore
import VideoToolbox

enum ObsVirtualCameraError: LocalizedError {
    case extensionNotEnabled
    case sinkStreamUnavailable
    case startFailed(OSStatus)

    var errorDescription: String? {
        switch self {
        case .extensionNotEnabled:
            "未检测到已启用的 OBS 虚拟摄像头，请先在「系统设置 → 通用 → 登录项与扩展 → 相机扩展」开启 OBS Virtual Camera，或使用「本地流给 OBS 媒体源」"
        case .sinkStreamUnavailable:
            "找到 OBS 虚拟摄像头但未暴露写入通道，可改用「本地流给 OBS 媒体源」"
        case .startFailed(let status):
            "无法向 OBS 虚拟摄像头写入（错误 \(status)），可改用「本地流给 OBS 媒体源」"
        }
    }
}

/// Decodes incoming Annex-B H.264/HEVC frames with hardware VideoToolbox and
/// pushes NV12 `CMSampleBuffer`s directly into the already-signed macOS
/// `OBS Virtual Camera` CMIOExtension sink stream (without requiring OBS Studio
/// to stay open).
final class ObsVirtualCameraSink: @unchecked Sendable {
    private static let obsDeviceUID = "7626645E-4425-469E-9D8B-97E0FA59AC75"

    private let lock = NSLock()
    private var deviceID: CMIODeviceID = 0
    private var sinkStreamID: CMIOStreamID = 0
    private var sinkQueue: CMSimpleQueue?
    private var active = false

    private var decompressionSession: VTDecompressionSession?
    private var formatDescription: CMVideoFormatDescription?
    private var activeCodec: MirrorCodec?
    private var cachedVps: [Data] = []
    private var cachedSps: [Data] = []
    private var cachedPps: [Data] = []

    private var presentation: CameraPresentation = .defaultLandscape
    private var mirrored = false
    private lazy var ciContext = CIContext(options: [.useSoftwareRenderer: false])
    private var outputPool: CVPixelBufferPool?
    private var poolWidth = 0
    private var poolHeight = 0

    var isRunning: Bool {
        lock.withLock { active }
    }

    func updatePresentation(_ presentation: CameraPresentation, mirrored: Bool) {
        lock.withLock {
            self.presentation = presentation
            self.mirrored = mirrored
        }
    }

    static func findObsDeviceID() -> CMIODeviceID? {
        var address = CMIOObjectPropertyAddress(
            mSelector: CMIOObjectPropertySelector(kCMIOHardwarePropertyDevices),
            mScope: CMIOObjectPropertyScope(kCMIOObjectPropertyScopeGlobal),
            mElement: CMIOObjectPropertyElement(kCMIOObjectPropertyElementMain)
        )
        var dataSize: UInt32 = 0
        guard CMIOObjectGetPropertyDataSize(
            CMIOObjectID(kCMIOObjectSystemObject),
            &address,
            0,
            nil,
            &dataSize
        ) == noErr, dataSize > 0 else {
            return nil
        }
        let count = Int(dataSize) / MemoryLayout<CMIODeviceID>.size
        var devices = [CMIODeviceID](repeating: 0, count: count)
        var dataUsed: UInt32 = 0
        guard CMIOObjectGetPropertyData(
            CMIOObjectID(kCMIOObjectSystemObject),
            &address,
            0,
            nil,
            dataSize,
            &dataUsed,
            &devices
        ) == noErr else {
            return nil
        }

        for dev in devices {
            let uid = readStringProperty(objectID: dev, selector: CMIOObjectPropertySelector(kCMIODevicePropertyDeviceUID))
            let name = readStringProperty(objectID: dev, selector: CMIOObjectPropertySelector(kCMIOObjectPropertyName))
            if uid == obsDeviceUID || (name?.localizedCaseInsensitiveContains("OBS Virtual Camera") == true) {
                return dev
            }
        }
        return nil
    }

    func start() throws {
        lock.lock()
        defer { lock.unlock() }
        if active { return }

        guard let devID = Self.findObsDeviceID() else {
            throw ObsVirtualCameraError.extensionNotEnabled
        }
        guard let streamID = Self.findSinkStreamID(deviceID: devID) else {
            throw ObsVirtualCameraError.sinkStreamUnavailable
        }

        var unmanagedQueue: Unmanaged<CMSimpleQueue>?
        let queueStatus = CMIOStreamCopyBufferQueue(
            streamID,
            { _, _, _ in },
            nil,
            &unmanagedQueue
        )
        guard queueStatus == noErr, let queue = unmanagedQueue?.takeRetainedValue() else {
            throw ObsVirtualCameraError.startFailed(queueStatus)
        }

        let startStatus = CMIODeviceStartStream(devID, streamID)
        guard startStatus == noErr else {
            throw ObsVirtualCameraError.startFailed(startStatus)
        }

        self.deviceID = devID
        self.sinkStreamID = streamID
        self.sinkQueue = queue
        self.active = true
    }

    func stop() {
        lock.lock()
        defer { lock.unlock() }
        guard active else { return }
        active = false
        invalidateDecoderLocked()
        if deviceID != 0 && sinkStreamID != 0 {
            _ = CMIODeviceStopStream(deviceID, sinkStreamID)
        }
        deviceID = 0
        sinkStreamID = 0
        sinkQueue = nil
    }

    deinit {
        stop()
    }

    func resetDecoder() {
        lock.lock()
        defer { lock.unlock() }
        invalidateDecoderLocked()
    }

    func enqueue(annexB: Data, codec: MirrorCodec) {
        let parsed = MirrorVideoParser.parseAccessUnit(annexB, codec: codec)
        lock.lock()
        defer { lock.unlock() }
        guard active, let queue = sinkQueue else { return }

        if activeCodec != codec {
            invalidateDecoderLocked()
            activeCodec = codec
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
            if let desc = makeFormatDescriptionLocked(codec: codec) {
                formatDescription = desc
                recreateDecoderLocked(formatDescription: desc)
            }
        }

        guard parsed.containsMediaSlice,
              let formatDescription,
              let session = decompressionSession,
              CMSimpleQueueGetCount(queue) < CMSimpleQueueGetCapacity(queue)
        else {
            return
        }

        guard let compressedSample = makeCompressedSampleBuffer(
            payload: parsed.samplePayload,
            formatDescription: formatDescription
        ) else {
            return
        }

        var flagsOut = VTDecodeInfoFlags()
        let decodedBox = DecodedImageBox()
        let status = VTDecompressionSessionDecodeFrame(
            session,
            sampleBuffer: compressedSample,
            flags: [],
            infoFlagsOut: &flagsOut
        ) { status, _, imageBuffer, _, _ in
            guard status == noErr, let pixelBuffer = imageBuffer else { return }
            decodedBox.buffer = pixelBuffer
        }
        if status != noErr {
            // Re-sync cleanly on the next parameter set / keyframe.
            invalidateDecoderLocked()
            return
        }
        if let pixelBuffer = decodedBox.buffer {
            let outputBuffer = transformPixelBufferLocked(pixelBuffer)
            Self.enqueuePixelBuffer(outputBuffer, into: queue)
        }
    }

    private func transformPixelBufferLocked(_ pixelBuffer: CVImageBuffer) -> CVImageBuffer {
        if presentation.rotationDegrees == 0 && !presentation.cropToFill && !mirrored {
            return pixelBuffer
        }

        var image = CIImage(cvPixelBuffer: pixelBuffer)
        switch presentation.rotationDegrees {
        case 90:
            image = image.oriented(.right)
        case 180:
            image = image.oriented(.down)
        case 270:
            image = image.oriented(.left)
        default:
            break
        }
        if image.extent.origin != .zero {
            image = image.transformed(
                by: CGAffineTransform(
                    translationX: -image.extent.origin.x,
                    y: -image.extent.origin.y
                )
            )
        }
        if presentation.cropToFill, let crop = presentation.cropRect {
            let imgW = image.extent.width
            let imgH = image.extent.height
            let cropW = min(CGFloat(crop.width), imgW)
            let cropH = min(CGFloat(crop.height), imgH)
            let cropX = min(CGFloat(crop.x), max(0, imgW - cropW))
            let cropY = max(0, imgH - CGFloat(crop.y) - cropH)
            image = image.cropped(to: CGRect(x: cropX, y: cropY, width: cropW, height: cropH))
            if image.extent.origin != .zero {
                image = image.transformed(
                    by: CGAffineTransform(
                        translationX: -image.extent.origin.x,
                        y: -image.extent.origin.y
                    )
                )
            }
        }
        if mirrored {
            image = image.oriented(.upMirrored)
            if image.extent.origin != .zero {
                image = image.transformed(
                    by: CGAffineTransform(
                        translationX: -image.extent.origin.x,
                        y: -image.extent.origin.y
                    )
                )
            }
        }

        let outW = max(2, Int(image.extent.width.rounded()) & ~1)
        let outH = max(2, Int(image.extent.height.rounded()) & ~1)
        guard let outBuffer = acquireOutputBufferLocked(width: outW, height: outH) else {
            return pixelBuffer
        }
        ciContext.render(image, to: outBuffer)
        return outBuffer
    }

    private func acquireOutputBufferLocked(width: Int, height: Int) -> CVPixelBuffer? {
        if outputPool == nil || poolWidth != width || poolHeight != height {
            outputPool = nil
            poolWidth = width
            poolHeight = height
            let bufferAttrs: [CFString: Any] = [
                kCVPixelBufferPixelFormatTypeKey: kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange,
                kCVPixelBufferWidthKey: width,
                kCVPixelBufferHeightKey: height,
                kCVPixelBufferIOSurfacePropertiesKey: [:] as [CFString: Any],
            ]
            var created: CVPixelBufferPool?
            let status = CVPixelBufferPoolCreate(
                kCFAllocatorDefault,
                nil,
                bufferAttrs as CFDictionary,
                &created
            )
            if status == kCVReturnSuccess {
                outputPool = created
            }
        }
        guard let pool = outputPool else { return nil }
        var outBuffer: CVPixelBuffer?
        guard CVPixelBufferPoolCreatePixelBuffer(kCFAllocatorDefault, pool, &outBuffer) == kCVReturnSuccess else {
            return nil
        }
        return outBuffer
    }

    private func invalidateDecoderLocked() {
        if let session = decompressionSession {
            VTDecompressionSessionInvalidate(session)
            decompressionSession = nil
        }
        formatDescription = nil
        activeCodec = nil
        cachedVps = []
        cachedSps = []
        cachedPps = []
    }

    private func recreateDecoderLocked(formatDescription: CMVideoFormatDescription) {
        if let existing = decompressionSession {
            VTDecompressionSessionInvalidate(existing)
            decompressionSession = nil
        }
        let attrs: [CFString: Any] = [
            kCVPixelBufferPixelFormatTypeKey: kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange,
            kCVPixelBufferIOSurfacePropertiesKey: [:] as [CFString: Any],
        ]
        var session: VTDecompressionSession?
        let status = VTDecompressionSessionCreate(
            allocator: kCFAllocatorDefault,
            formatDescription: formatDescription,
            decoderSpecification: nil,
            imageBufferAttributes: attrs as CFDictionary,
            outputCallback: nil,
            decompressionSessionOut: &session
        )
        if status == noErr {
            decompressionSession = session
        }
    }

    private static func enqueuePixelBuffer(_ pixelBuffer: CVImageBuffer, into queue: CMSimpleQueue) {
        guard CMSimpleQueueGetCount(queue) < CMSimpleQueueGetCapacity(queue) else { return }
        var videoFormat: CMVideoFormatDescription?
        guard CMVideoFormatDescriptionCreateForImageBuffer(
            allocator: kCFAllocatorDefault,
            imageBuffer: pixelBuffer,
            formatDescriptionOut: &videoFormat
        ) == noErr, let videoFormat else {
            return
        }
        let now = CMClockGetTime(CMClockGetHostTimeClock())
        var timing = CMSampleTimingInfo(
            duration: CMTime(value: 1, timescale: 30),
            presentationTimeStamp: now,
            decodeTimeStamp: .invalid
        )
        var sampleBuffer: CMSampleBuffer?
        guard CMSampleBufferCreateReadyWithImageBuffer(
            allocator: kCFAllocatorDefault,
            imageBuffer: pixelBuffer,
            formatDescription: videoFormat,
            sampleTiming: &timing,
            sampleBufferOut: &sampleBuffer
        ) == noErr, let sampleBuffer else {
            return
        }
        let retained = Unmanaged.passRetained(sampleBuffer).toOpaque()
        if CMSimpleQueueEnqueue(queue, element: retained) != noErr {
            Unmanaged<CMSampleBuffer>.fromOpaque(retained).release()
        }
    }

    private func makeFormatDescriptionLocked(codec: MirrorCodec) -> CMVideoFormatDescription? {
        switch codec {
        case .h264:
            guard !cachedSps.isEmpty, !cachedPps.isEmpty else { return nil }
            return createFormatDescription(paramSets: cachedSps + cachedPps) { count, ptrs, sizes, out in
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
            return createFormatDescription(paramSets: cachedVps + cachedSps + cachedPps) { count, ptrs, sizes, out in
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
        creator: (
            Int,
            UnsafePointer<UnsafePointer<UInt8>>,
            UnsafePointer<Int>,
            UnsafeMutablePointer<CMFormatDescription?>
        ) -> OSStatus
    ) -> CMVideoFormatDescription? {
        var pointers: [UnsafePointer<UInt8>] = []
        var sizes: [Int] = []
        pointers.reserveCapacity(paramSets.count)
        sizes.reserveCapacity(paramSets.count)

        var copiedBuffers: [UnsafeMutablePointer<UInt8>] = []
        defer {
            for buf in copiedBuffers { buf.deallocate() }
        }
        for set in paramSets {
            let buf = UnsafeMutablePointer<UInt8>.allocate(capacity: set.count)
            set.copyBytes(to: buf, count: set.count)
            copiedBuffers.append(buf)
            pointers.append(UnsafePointer(buf))
            sizes.append(set.count)
        }
        var out: CMFormatDescription?
        let status = pointers.withUnsafeBufferPointer { ptrBuf in
            sizes.withUnsafeBufferPointer { sizeBuf in
                guard let pBase = ptrBuf.baseAddress, let sBase = sizeBuf.baseAddress else {
                    return OSStatus(kCMFormatDescriptionError_InvalidParameter)
                }
                return creator(paramSets.count, pBase, sBase, &out)
            }
        }
        return status == noErr ? out : nil
    }

    private func makeCompressedSampleBuffer(
        payload: Data,
        formatDescription: CMVideoFormatDescription
    ) -> CMSampleBuffer? {
        var blockBuffer: CMBlockBuffer?
        let allocStatus = CMBlockBufferCreateWithMemoryBlock(
            allocator: kCFAllocatorDefault,
            memoryBlock: nil,
            blockLength: payload.count,
            blockAllocator: kCFAllocatorDefault,
            customBlockSource: nil,
            offsetToData: 0,
            dataLength: payload.count,
            flags: 0,
            blockBufferOut: &blockBuffer
        )
        guard allocStatus == kCMBlockBufferNoErr, let blockBuffer else { return nil }
        let replaceStatus = payload.withUnsafeBytes { raw in
            guard let base = raw.baseAddress else { return OSStatus(-1) }
            return CMBlockBufferReplaceDataBytes(
                with: base,
                blockBuffer: blockBuffer,
                offsetIntoDestination: 0,
                dataLength: payload.count
            )
        }
        guard replaceStatus == kCMBlockBufferNoErr else { return nil }
        var timing = CMSampleTimingInfo(
            duration: .invalid,
            presentationTimeStamp: CMClockGetTime(CMClockGetHostTimeClock()),
            decodeTimeStamp: .invalid
        )
        var size = payload.count
        var sample: CMSampleBuffer?
        let status = CMSampleBufferCreateReady(
            allocator: kCFAllocatorDefault,
            dataBuffer: blockBuffer,
            formatDescription: formatDescription,
            sampleCount: 1,
            sampleTimingEntryCount: 1,
            sampleTimingArray: &timing,
            sampleSizeEntryCount: 1,
            sampleSizeArray: &size,
            sampleBufferOut: &sample
        )
        return status == noErr ? sample : nil
    }

    private static func findSinkStreamID(deviceID: CMIODeviceID) -> CMIOStreamID? {
        var address = CMIOObjectPropertyAddress(
            mSelector: CMIOObjectPropertySelector(kCMIODevicePropertyStreams),
            mScope: CMIOObjectPropertyScope(kCMIOObjectPropertyScopeGlobal),
            mElement: CMIOObjectPropertyElement(kCMIOObjectPropertyElementMain)
        )
        var dataSize: UInt32 = 0
        guard CMIOObjectGetPropertyDataSize(deviceID, &address, 0, nil, &dataSize) == noErr,
              dataSize > 0
        else {
            return nil
        }
        let count = Int(dataSize) / MemoryLayout<CMIOStreamID>.size
        var streams = [CMIOStreamID](repeating: 0, count: count)
        var dataUsed: UInt32 = 0
        guard CMIOObjectGetPropertyData(deviceID, &address, 0, nil, dataSize, &dataUsed, &streams) == noErr else {
            return nil
        }
        for streamID in streams {
            var dirAddress = CMIOObjectPropertyAddress(
                mSelector: CMIOObjectPropertySelector(kCMIOStreamPropertyDirection),
                mScope: CMIOObjectPropertyScope(kCMIOObjectPropertyScopeGlobal),
                mElement: CMIOObjectPropertyElement(kCMIOObjectPropertyElementMain)
            )
            var direction: UInt32 = 1
            var dirUsed: UInt32 = 0
            if CMIOObjectGetPropertyData(
                streamID,
                &dirAddress,
                0,
                nil,
                UInt32(MemoryLayout<UInt32>.size),
                &dirUsed,
                &direction
            ) == noErr, direction == 0 {
                return streamID
            }
        }
        return nil
    }

    private static func readStringProperty(
        objectID: CMIOObjectID,
        selector: CMIOObjectPropertySelector
    ) -> String? {
        var address = CMIOObjectPropertyAddress(
            mSelector: selector,
            mScope: CMIOObjectPropertyScope(kCMIOObjectPropertyScopeGlobal),
            mElement: CMIOObjectPropertyElement(kCMIOObjectPropertyElementMain)
        )
        var value: Unmanaged<CFString>?
        var used: UInt32 = 0
        let status = CMIOObjectGetPropertyData(
            objectID,
            &address,
            0,
            nil,
            UInt32(MemoryLayout<Unmanaged<CFString>?>.size),
            &used,
            &value
        )
        guard status == noErr, let cf = value?.takeRetainedValue() else {
            return nil
        }
        return cf as String
    }
}

private final class DecodedImageBox: @unchecked Sendable {
    var buffer: CVImageBuffer?
}
