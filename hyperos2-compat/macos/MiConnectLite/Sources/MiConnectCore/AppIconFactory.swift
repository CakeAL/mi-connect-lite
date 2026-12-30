import AppKit
import SwiftUI

public enum AppIconFactory {
    /// Draws a crisp 18×18pt monochrome template icon for the macOS menu bar:
    /// rounded squircle frame with opposing bidirectional transfer arrows.
    public static func menuBarTemplateImage(running: Bool, transferring: Bool) -> NSImage {
        let size = NSSize(width: 18, height: 18)
        let scale = 2
        let pixelWidth = Int(size.width) * scale
        let pixelHeight = Int(size.height) * scale

        guard let rep = NSBitmapImageRep(
            bitmapDataPlanes: nil,
            pixelsWide: pixelWidth,
            pixelsHigh: pixelHeight,
            bitsPerSample: 8,
            samplesPerPixel: 4,
            hasAlpha: true,
            isPlanar: false,
            colorSpaceName: .deviceRGB,
            bytesPerRow: 0,
            bitsPerPixel: 0
        ) else {
            return NSImage(size: size)
        }
        rep.size = size

        NSGraphicsContext.saveGraphicsState()
        if let ctx = NSGraphicsContext(bitmapImageRep: rep) {
            NSGraphicsContext.current = ctx
            let alpha: CGFloat = running ? 1.0 : 0.42
            let strokeColor = NSColor.black.withAlphaComponent(alpha)
            strokeColor.setStroke()
            strokeColor.setFill()

            // Outer squircle frame
            let frameRect = NSRect(x: 1.75, y: 1.75, width: 14.5, height: 14.5)
            let framePath = NSBezierPath(roundedRect: frameRect, xRadius: 3.9, yRadius: 3.9)
            framePath.lineWidth = 1.4
            framePath.stroke()

            // Upper right-pointing arrow (→)
            let upper = NSBezierPath()
            upper.lineCapStyle = .round
            upper.lineJoinStyle = .round
            upper.lineWidth = 1.45
            upper.move(to: NSPoint(x: 4.8, y: 11.1))
            upper.line(to: NSPoint(x: 12.9, y: 11.1))
            upper.move(to: NSPoint(x: 10.6, y: 13.1))
            upper.line(to: NSPoint(x: 12.9, y: 11.1))
            upper.line(to: NSPoint(x: 10.6, y: 9.1))
            upper.stroke()

            // Lower left-pointing arrow (←)
            let lower = NSBezierPath()
            lower.lineCapStyle = .round
            lower.lineJoinStyle = .round
            lower.lineWidth = 1.45
            lower.move(to: NSPoint(x: 13.2, y: 6.9))
            lower.line(to: NSPoint(x: 5.1, y: 6.9))
            lower.move(to: NSPoint(x: 7.4, y: 8.9))
            lower.line(to: NSPoint(x: 5.1, y: 6.9))
            lower.line(to: NSPoint(x: 7.4, y: 4.9))
            lower.stroke()

            // Active transfer badge dot
            if transferring {
                let dotRect = NSRect(x: 13.3, y: 13.3, width: 4.0, height: 4.0)
                NSBezierPath(ovalIn: dotRect).fill()
            }
        }
        NSGraphicsContext.restoreGraphicsState()

        let image = NSImage(size: size)
        image.addRepresentation(rep)
        image.isTemplate = true
        return image
    }
}

/// Full-color MiConnect brand icon rendered in SwiftUI for headers and panels.
public struct AppBrandIconView: View {
    public let size: CGFloat

    public init(size: CGFloat = 24) {
        self.size = size
    }

    public var body: some View {
        ZStack {
            RoundedRectangle(cornerRadius: size * 0.24, style: .continuous)
                .fill(
                    LinearGradient(
                        colors: [
                            Color(red: 1.0, green: 0.58, blue: 0.20),
                            Color(red: 1.0, green: 0.36, blue: 0.12),
                            Color(red: 0.87, green: 0.18, blue: 0.09),
                        ],
                        startPoint: .topLeading,
                        endPoint: .bottomTrailing
                    )
                )
                .overlay(
                    RoundedRectangle(cornerRadius: size * 0.24, style: .continuous)
                        .stroke(Color.white.opacity(0.28), lineWidth: max(0.75, size * 0.03))
                )

            BidirectionalArrowsShape()
                .stroke(
                    Color.white,
                    style: StrokeStyle(
                        lineWidth: max(1.5, size * 0.09),
                        lineCap: .round,
                        lineJoin: .round
                    )
                )
                .padding(size * 0.22)
        }
        .frame(width: size, height: size)
        .shadow(color: Color.orange.opacity(0.25), radius: size * 0.14, x: 0, y: size * 0.06)
    }
}

private struct BidirectionalArrowsShape: Shape {
    func path(in rect: CGRect) -> Path {
        var path = Path()
        let w = rect.width
        let h = rect.height

        let upperY = h * 0.30
        let lowerY = h * 0.70
        let leftX = w * 0.06
        let rightX = w * 0.94
        let headW = w * 0.24
        let headH = h * 0.19

        // Upper right-pointing arrow
        path.move(to: CGPoint(x: leftX, y: upperY))
        path.addLine(to: CGPoint(x: rightX, y: upperY))
        path.move(to: CGPoint(x: rightX - headW, y: upperY - headH))
        path.addLine(to: CGPoint(x: rightX, y: upperY))
        path.addLine(to: CGPoint(x: rightX - headW, y: upperY + headH))

        // Lower left-pointing arrow
        path.move(to: CGPoint(x: rightX, y: lowerY))
        path.addLine(to: CGPoint(x: leftX, y: lowerY))
        path.move(to: CGPoint(x: leftX + headW, y: lowerY - headH))
        path.addLine(to: CGPoint(x: leftX, y: lowerY))
        path.addLine(to: CGPoint(x: leftX + headW, y: lowerY + headH))

        return path
    }
}
