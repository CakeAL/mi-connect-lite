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

/// Recognizes a single vertical navigation action for a three-finger trackpad drag.
struct MirrorTrackpadNavigation {
    private var start: CGPoint?
    private var triggered = false

    var isTracking: Bool { start != nil || triggered }
    var hasTriggered: Bool { triggered }

    mutating func update(_ points: [CGPoint]) -> MirrorCommandType? {
        guard points.count == 3 else {
            start = nil
            if points.isEmpty { triggered = false }
            return nil
        }
        guard !triggered else { return nil }
        let center = CGPoint(
            x: points.reduce(0) { $0 + $1.x } / 3,
            y: points.reduce(0) { $0 + $1.y } / 3
        )
        guard let start else {
            self.start = center
            return nil
        }
        let dx = center.x - start.x
        let dy = center.y - start.y
        guard abs(dy) >= 0.14, abs(dy) >= 1.5 * abs(dx) else { return nil }
        triggered = true
        return dy > 0 ? .menu : .home
    }
}

/// Chooses one phone command during a Dock swipe captured by the mirror.
struct MirrorCapturedNavigation {
    private var sent = false
    private var dockProgress = 0.0

    mutating func update(travel: Double?, progress: Double, ended: Bool) -> MirrorCommandType? {
        guard !sent else { return nil }
        if progress.isFinite, progress != 0 { dockProgress = progress }
        let direction: Double
        if let travel, travel.isFinite, abs(travel) >= (ended ? 0.015 : 0.045) {
            direction = travel
        } else if ended, abs(dockProgress) >= 0.015 {
            direction = dockProgress
        } else {
            return nil
        }
        sent = true
        return direction > 0 ? .menu : .home
    }
}

/// Two virtual fingers with a fixed midpoint in phone coordinates for a pinch or rotation.
struct MirrorTrackpadTransform {
    enum Kind {
        case pinch, rotation
    }

    private let center: CGPoint
    private let bounds: CGRect
    private let initialRadius: CGFloat
    private let initialAngle: CGFloat

    init(anchor: MirrorTouchPoint, phoneSize: CGSize, kind: Kind = .rotation) {
        bounds = CGRect(x: 0, y: 0, width: phoneSize.width - 1, height: phoneSize.height - 1)
        let shortSide = min(bounds.width, bounds.height)
        let centerBounds: CGRect
        switch kind {
        case .pinch:
            // A wide initial span clears Android's minimum span and leaves room to pinch inward.
            initialRadius = shortSide * 0.22
            let angle: CGFloat = bounds.width < bounds.height ? .pi / 3 : .pi / 6
            initialAngle = angle
            let spreadRadius = initialRadius * 1.8
            centerBounds = bounds.insetBy(dx: spreadRadius * cos(angle), dy: spreadRadius * sin(angle))
        case .rotation:
            let inset = shortSide * 0.18
            initialRadius = inset * 0.45
            initialAngle = 0
            centerBounds = bounds.insetBy(dx: inset, dy: inset)
        }
        center = CGPoint(
            x: min(max(CGFloat(anchor.x), centerBounds.minX), centerBounds.maxX),
            y: min(max(CGFloat(anchor.y), centerBounds.minY), centerBounds.maxY)
        )
    }

    static func scale(forMagnification magnification: CGFloat) -> CGFloat {
        pow(max(0.1, 1 + magnification), 1.65)
    }

    func points(scale: CGFloat = 1, rotation: CGFloat = 0) -> [MirrorTouchPoint] {
        let horizontal = cos(initialAngle + rotation)
        let vertical = -sin(initialAngle + rotation) // AppKit rotation uses an upward Y axis.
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
