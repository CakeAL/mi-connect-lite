import AppKit
import Foundation
import MiConnectCore
import UniformTypeIdentifiers

/// Extracts files, raw images, or plain text from an `NSDraggingInfo` pasteboard
/// for `duo.screen.ProtoDrag` (Mac -> phone drag-in).
enum MirrorDragPayloadExtractor {
    struct Extracted {
        let files: [MirrorDragFile]
        let text: String?

        var isEmpty: Bool {
            files.isEmpty && (text?.isEmpty ?? true)
        }
    }

    private static let maxExpandedFiles = 64
    private static let stagingDir: URL = FileManager.default.temporaryDirectory
        .appendingPathComponent("mi-connect-lite-drag-in", isDirectory: true)

    @MainActor
    static func extract(
        from info: NSDraggingInfo,
        materializeImages: Bool,
        sessionId: UInt64
    ) -> Extracted {
        let pasteboard = info.draggingPasteboard

        // 1. Prefer real file URLs from Finder / Photos / browsers.
        if let rawURLs = pasteboard.readObjects(
            forClasses: [NSURL.self],
            options: [.urlReadingFileURLsOnly: true]
        ) as? [URL], !rawURLs.isEmpty {
            let expanded = expandRegularFiles(rawURLs)
            if !expanded.isEmpty {
                let files = expanded.map { url -> MirrorDragFile in
                    let size = fileSize(of: url)
                    return MirrorDragFile(path: url.path, name: url.lastPathComponent, size: size)
                }
                return Extracted(files: files, text: nil)
            }
        }

        // 2. Raw image drag (e.g. dragged directly from browser, Preview, or screenshot preview).
        if let imageBytes = extractPNGData(from: pasteboard) {
            let filename = "image-\(sessionId).png"
            let path: String
            if materializeImages {
                path = materializeTempFile(data: imageBytes, filename: filename) ?? stagingDir.appendingPathComponent(filename).path
            } else {
                path = stagingDir.appendingPathComponent(filename).path
            }
            return Extracted(
                files: [MirrorDragFile(path: path, name: filename, size: UInt64(imageBytes.count))],
                text: nil
            )
        }

        // 3. Plain text drag fallback.
        if let text = pasteboard.string(forType: .string)?.trimmingCharacters(in: .newlines), !text.isEmpty {
            return Extracted(files: [], text: text)
        }

        return Extracted(files: [], text: nil)
    }

    static func utiString(forFilename filename: String) -> String {
        let ext = URL(fileURLWithPath: filename).pathExtension
        if !ext.isEmpty, let utType = UTType(filenameExtension: ext) {
            return utType.identifier
        }
        return UTType.data.identifier
    }

    private static func expandRegularFiles(_ urls: [URL]) -> [URL] {
        let fm = FileManager.default
        var results: [URL] = []
        for raw in urls {
            if results.count >= maxExpandedFiles { break }
            let url = raw.standardizedFileURL
            var isDir: ObjCBool = false
            guard fm.fileExists(atPath: url.path, isDirectory: &isDir) else { continue }
            if !isDir.boolValue {
                if !shouldSkipFile(url) {
                    results.append(url)
                }
                continue
            }
            guard let enumerator = fm.enumerator(
                at: url,
                includingPropertiesForKeys: [.isRegularFileKey],
                options: [.skipsHiddenFiles, .skipsPackageDescendants]
            ) else { continue }
            for case let child as URL in enumerator {
                if results.count >= maxExpandedFiles { break }
                let values = try? child.resourceValues(forKeys: [.isRegularFileKey])
                if values?.isRegularFile == true && !shouldSkipFile(child) {
                    results.append(child)
                }
            }
        }
        return results
    }

    private static func shouldSkipFile(_ url: URL) -> Bool {
        let name = url.lastPathComponent
        return name.isEmpty || name == ".DS_Store" || name.hasPrefix("._")
    }

    private static func fileSize(of url: URL) -> UInt64 {
        let attrs = try? FileManager.default.attributesOfItem(atPath: url.path)
        return (attrs?[.size] as? NSNumber)?.uint64Value ?? 0
    }

    private static func extractPNGData(from pasteboard: NSPasteboard) -> Data? {
        if let png = pasteboard.data(forType: .png), !png.isEmpty {
            return png
        }
        if let tiff = pasteboard.data(forType: .tiff),
           let rep = NSBitmapImageRep(data: tiff),
           let png = rep.representation(using: .png, properties: [:])
        {
            return png
        }
        if let image = NSImage(pasteboard: pasteboard),
           let tiff = image.tiffRepresentation,
           let rep = NSBitmapImageRep(data: tiff),
           let png = rep.representation(using: .png, properties: [:])
        {
            return png
        }
        return nil
    }

    private static func materializeTempFile(data: Data, filename: String) -> String? {
        let fm = FileManager.default
        do {
            try fm.createDirectory(at: stagingDir, withIntermediateDirectories: true)
            let dest = stagingDir.appendingPathComponent(filename)
            try data.write(to: dest, options: .atomic)
            return dest.path
        } catch {
            return nil
        }
    }
}

/// Bridges Phone -> Mac drag-out (`NSFilePromiseProvider`) to staged files delivered
/// over the Rust `pcmanager:synergy` Express channel.
final class PhoneDragPromiseCoordinator: NSObject, NSFilePromiseProviderDelegate, @unchecked Sendable {
    let sessionId: UInt64
    private let expectedFiles: [MirrorDragFile]
    private let condition = NSCondition()
    private var received: [(filename: String, path: String)] = []
    private var claimedIndices: Set<Int> = []
    private var cancelled = false

    private static let promiseQueue: OperationQueue = {
        let q = OperationQueue()
        q.name = "com.miconnectlite.mirror.dragpromise"
        q.qualityOfService = .userInitiated
        return q
    }()

    init(sessionId: UInt64, files: [MirrorDragFile]) {
        self.sessionId = sessionId
        self.expectedFiles = files
        super.init()
    }

    func deliverReceivedFile(sessionId incomingSessionId: UInt64, filename: String, path: String) {
        guard incomingSessionId == 0 || incomingSessionId == sessionId else { return }
        condition.lock()
        received.append((filename: filename, path: path))
        condition.broadcast()
        condition.unlock()
    }

    func cancel() {
        condition.lock()
        cancelled = true
        condition.broadcast()
        condition.unlock()
    }

    func operationQueue(for filePromiseProvider: NSFilePromiseProvider) -> OperationQueue {
        Self.promiseQueue
    }

    func filePromiseProvider(_ filePromiseProvider: NSFilePromiseProvider, fileNameForType fileType: String) -> String {
        if let idx = filePromiseProvider.userInfo as? Int, expectedFiles.indices.contains(idx) {
            let name = expectedFiles[idx].name
            if !name.isEmpty { return name }
        }
        return "phone-drag-\(sessionId).bin"
    }

    func filePromiseProvider(
        _ filePromiseProvider: NSFilePromiseProvider,
        writePromiseTo url: URL,
        completionHandler: @escaping (Error?) -> Void
    ) {
        let index = (filePromiseProvider.userInfo as? Int) ?? 0
        let wantedName = expectedFiles.indices.contains(index) ? expectedFiles[index].name : ""
        let deadline = Date().addingTimeInterval(60)

        condition.lock()
        var matchedPath: String?
        while !cancelled {
            if let foundIdx = findMatchingReceivedIndex(wantedName: wantedName) {
                claimedIndices.insert(foundIdx)
                matchedPath = received[foundIdx].path
                break
            }
            if !condition.wait(until: deadline) {
                break
            }
        }
        let wasCancelled = cancelled
        condition.unlock()

        guard let sourcePath = matchedPath else {
            let err = NSError(
                domain: NSCocoaErrorDomain,
                code: wasCancelled ? NSUserCancelledError : NSFileReadUnknownError,
                userInfo: [
                    NSLocalizedDescriptionKey: wasCancelled
                        ? "手机拖拽已取消"
                        : "等待手机发送拖拽文件超时",
                ]
            )
            completionHandler(err)
            return
        }

        let fm = FileManager.default
        let sourceURL = URL(fileURLWithPath: sourcePath)
        do {
            if fm.fileExists(atPath: url.path) {
                try fm.removeItem(at: url)
            }
            try fm.copyItem(at: sourceURL, to: url)
            try? fm.removeItem(at: sourceURL)
            completionHandler(nil)
        } catch {
            completionHandler(error)
        }
    }

    private func findMatchingReceivedIndex(wantedName: String) -> Int? {
        if !wantedName.isEmpty,
           let exact = received.indices.first(where: { !claimedIndices.contains($0) && received[$0].filename == wantedName })
        {
            return exact
        }
        return received.indices.first(where: { !claimedIndices.contains($0) })
    }
}
