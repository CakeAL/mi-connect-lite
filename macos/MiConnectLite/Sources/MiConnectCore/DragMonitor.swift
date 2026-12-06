import AppKit

/// Monitors global mouse drags containing file URLs on `NSPasteboard(name: .drag)`
/// so dragging any file anywhere on macOS can auto-pop the menu bar drop shelf.
@MainActor
public final class DragMonitor {
    private var globalMonitor: Any?
    private var localMonitor: Any?
    private var lastDragChangeCount: Int
    private var lastDragCheckTime: TimeInterval = 0
    private let isEnabled: () -> Bool
    private let onFileDragStarted: () -> Void
    private let onMouseUp: () -> Void

    public init(
        isEnabled: @escaping () -> Bool,
        onFileDragStarted: @escaping () -> Void,
        onMouseUp: @escaping () -> Void
    ) {
        self.isEnabled = isEnabled
        self.onFileDragStarted = onFileDragStarted
        self.onMouseUp = onMouseUp
        self.lastDragChangeCount = NSPasteboard(name: .drag).changeCount
    }

    public func start() {
        stop()
        globalMonitor = NSEvent.addGlobalMonitorForEvents(matching: [.leftMouseDragged, .leftMouseUp]) { [weak self] event in
            MainActor.assumeIsolated {
                self?.handleEvent(event)
            }
        }
        localMonitor = NSEvent.addLocalMonitorForEvents(matching: [.leftMouseDragged, .leftMouseUp]) { [weak self] event in
            MainActor.assumeIsolated {
                self?.handleEvent(event)
            }
            return event
        }
    }

    public func stop() {
        if let globalMonitor {
            NSEvent.removeMonitor(globalMonitor)
            self.globalMonitor = nil
        }
        if let localMonitor {
            NSEvent.removeMonitor(localMonitor)
            self.localMonitor = nil
        }
    }

    private func handleEvent(_ event: NSEvent) {
        switch event.type {
        case .leftMouseDragged:
            guard isEnabled() else { return }
            guard event.timestamp - lastDragCheckTime >= 0.15 else { return }
            lastDragCheckTime = event.timestamp
            let pasteboard = NSPasteboard(name: .drag)
            let count = pasteboard.changeCount
            guard count != lastDragChangeCount else { return }
            lastDragChangeCount = count
            let hasFiles = pasteboard.canReadObject(
                forClasses: [NSURL.self],
                options: [.urlReadingFileURLsOnly: true]
            )
            if hasFiles {
                onFileDragStarted()
            }
        case .leftMouseUp:
            onMouseUp()
        default:
            break
        }
    }
}

/// Transparent overlay on `NSStatusBarButton` that triggers the drop shelf
/// immediately if the user drags a file directly onto the menu bar icon.
public final class StatusBarDropOverlayView: NSView {
    private let onDragEnteredFiles: () -> Void
    private let onFilesDropped: ([URL]) -> Void

    public init(
        frame: NSRect,
        onDragEnteredFiles: @escaping () -> Void,
        onFilesDropped: @escaping ([URL]) -> Void
    ) {
        self.onDragEnteredFiles = onDragEnteredFiles
        self.onFilesDropped = onFilesDropped
        super.init(frame: frame)
        registerForDraggedTypes([.fileURL])
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) {
        fatalError("init(coder:) has not been implemented")
    }

    // Pass clicks through to the underlying NSStatusBarButton.
    public override func hitTest(_ point: NSPoint) -> NSView? {
        nil
    }

    public override func draggingEntered(_ sender: any NSDraggingInfo) -> NSDragOperation {
        let urls = Self.extractFileURLs(from: sender.draggingPasteboard)
        guard !urls.isEmpty else { return [] }
        onDragEnteredFiles()
        return .copy
    }

    public override func performDragOperation(_ sender: any NSDraggingInfo) -> Bool {
        let urls = Self.extractFileURLs(from: sender.draggingPasteboard)
        guard !urls.isEmpty else { return false }
        onFilesDropped(urls)
        return true
    }

    static func extractFileURLs(from pasteboard: NSPasteboard) -> [URL] {
        let objects = pasteboard.readObjects(
            forClasses: [NSURL.self],
            options: [.urlReadingFileURLsOnly: true]
        ) as? [URL]
        return objects ?? []
    }
}
