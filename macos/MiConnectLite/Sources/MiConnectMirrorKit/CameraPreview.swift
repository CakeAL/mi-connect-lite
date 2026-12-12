import AppKit
import AVFoundation

/// All rectangles use AppKit's bottom-left origin, including the cropped output layer.
struct PreviewCrop {
    let region: CGRect

    init?(selection: CGRect, video: CGRect) {
        let rect = selection.standardized.intersection(video)
        guard rect.width >= 16, rect.height >= 16 else { return nil }
        region = CGRect(
            x: (rect.minX - video.minX) / video.width,
            y: (rect.minY - video.minY) / video.height,
            width: rect.width / video.width, height: rect.height / video.height
        )
    }

    func layerFrame(in size: CGSize) -> CGRect {
        let width = size.width / region.width
        let height = size.height / region.height
        return CGRect(x: -region.minX * width, y: -region.minY * height, width: width, height: height)
    }
}

@MainActor
final class PreviewSelection: NSView {
    var selected: ((CGRect?) -> Void)?
    private var start: NSPoint?
    private var rect = NSRect.zero
    override var acceptsFirstResponder: Bool { true }

    override func resetCursorRects() {
        addCursorRect(bounds, cursor: .crosshair)
    }

    override func draw(_ dirtyRect: NSRect) {
        let shade = NSBezierPath(rect: bounds)
        shade.append(NSBezierPath(rect: rect))
        shade.windingRule = .evenOdd
        NSColor.black.withAlphaComponent(0.45).setFill()
        shade.fill()
        NSColor.white.setStroke()
        NSBezierPath(rect: rect).stroke()
        let text = "拖选相机取景区 · Esc 取消"
        text.draw(at: NSPoint(x: 12, y: bounds.maxY - 32),
                  withAttributes: [.foregroundColor: NSColor.white, .backgroundColor: NSColor.black])
    }

    override func mouseDown(with event: NSEvent) {
        start = convert(event.locationInWindow, from: nil)
    }

    override func mouseDragged(with event: NSEvent) {
        guard let start else { return }
        let end = convert(event.locationInWindow, from: nil)
        rect = CGRect(x: start.x, y: start.y, width: end.x - start.x, height: end.y - start.y).standardized
        needsDisplay = true
    }

    override func mouseUp(with event: NSEvent) {
        mouseDragged(with: event)
        selected?(rect)
    }

    override func cancelOperation(_ sender: Any?) { selected?(nil) }
    override func rightMouseDown(with event: NSEvent) { selected?(nil) }
}

@MainActor
final class CameraPreview: NSView {
    let display = AVSampleBufferDisplayLayer()
    private let crop: PreviewCrop

    init(crop: PreviewCrop) {
        self.crop = crop
        super.init(frame: .zero)
        wantsLayer = true
        layer?.masksToBounds = true
        display.videoGravity = .resize
        layer?.addSublayer(display)
    }

    required init?(coder: NSCoder) { nil }

    override func layout() {
        super.layout()
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        display.frame = crop.layerFrame(in: bounds.size)
        CATransaction.commit()
    }

    override func mouseDown(with event: NSEvent) {
        if event.clickCount == 2 { window?.close() }
        else { window?.performDrag(with: event) }
    }
}
