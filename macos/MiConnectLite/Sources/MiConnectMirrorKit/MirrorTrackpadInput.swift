import CoreGraphics
import Foundation
import MiConnectCore

/// View-space input for a trackpad scroll translated into a single phone touch.
struct MirrorTrackpadScrollStart {
    private var delta = CGPoint.zero

    mutating func accumulate(_ movement: CGPoint, at cursor: CGPoint, in videoRect: CGRect)
        -> (position: CGPoint, delta: CGPoint)?
    {
        guard videoRect.contains(cursor) else { return nil }
        delta.x += movement.x
        delta.y += movement.y
        // Wait for intentional movement before putting a finger down on the phone.
        guard max(abs(delta.x), abs(delta.y)) >= 6 else { return nil }

        var position = cursor
        if abs(delta.x) > abs(delta.y) {
            // Reserve enough room for a slow page drag in either direction.
            let left = videoRect.minX + videoRect.width * 0.22
            let right = videoRect.maxX - videoRect.width * 0.22
            let inset = videoRect.width * 0.03
            position.x = delta.x > 0
                ? min(max(cursor.x, videoRect.minX + inset), left)
                : max(min(cursor.x, videoRect.maxX - inset), right)
        }
        return (position, delta)
    }
}

/// Two virtual fingers with a fixed midpoint in phone coordinates for a pinch or rotation.
struct MirrorTrackpadTransform {
    private let center: CGPoint
    private let bounds: CGRect
    private let initialRadius: CGFloat

    init(anchor: MirrorTouchPoint, phoneSize: CGSize) {
        bounds = CGRect(x: 0, y: 0, width: phoneSize.width - 1, height: phoneSize.height - 1)
        let inset = min(bounds.width, bounds.height) * 0.18
        let centerBounds = bounds.insetBy(dx: inset, dy: inset)
        center = CGPoint(
            x: min(max(CGFloat(anchor.x), centerBounds.minX), centerBounds.maxX),
            y: min(max(CGFloat(anchor.y), centerBounds.minY), centerBounds.maxY)
        )
        initialRadius = inset * 0.6
    }

    func points(scale: CGFloat = 1, rotation: CGFloat = 0) -> [MirrorTouchPoint] {
        let horizontal = cos(rotation)
        let vertical = -sin(rotation) // AppKit rotation uses an upward Y axis.
        let width = min(center.x - bounds.minX, bounds.maxX - center.x)
        let height = min(center.y - bounds.minY, bounds.maxY - center.y)
        let radius = min(
            initialRadius * max(scale, 0.18),
            width / max(abs(horizontal), .ulpOfOne),
            height / max(abs(vertical), .ulpOfOne)
        )
        let dx = radius * horizontal
        let dy = radius * vertical
        return [
            MirrorTouchPoint(id: 0, x: Int32((center.x - dx).rounded()), y: Int32((center.y - dy).rounded())),
            MirrorTouchPoint(id: 1, x: Int32((center.x + dx).rounded()), y: Int32((center.y + dy).rounded())),
        ]
    }
}
