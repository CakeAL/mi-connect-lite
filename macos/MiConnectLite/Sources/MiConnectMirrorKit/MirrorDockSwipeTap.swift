import AppKit

/// Filters the private vertical Dock gesture after AppKit has reported three fingers on the mirror.
@MainActor
final class MirrorDockSwipeTap {
    private enum DockSwipe {
        static let eventType: UInt32 = 30
        static let hidType = CGEventField(rawValue: 110)!
        static let motion = CGEventField(rawValue: 123)!
        static let phase = CGEventField(rawValue: 132)!
        static let phaseAlias = CGEventField(rawValue: 134)!
        static let dockSwipe: Int64 = 23
        static let vertical: Int64 = 2
    }

    private let shouldCapture: @MainActor () -> Bool
    private var port: CFMachPort?
    private var source: CFRunLoopSource?
    private var captured = false

    init(shouldCapture: @escaping @MainActor () -> Bool) {
        self.shouldCapture = shouldCapture
    }

    @discardableResult
    func start() -> Bool {
        if let port { return CGEvent.tapIsEnabled(tap: port) }
        guard let tap = CGEvent.tapCreate(
            tap: .cgSessionEventTap,
            place: .headInsertEventTap,
            options: .defaultTap,
            eventsOfInterest: CGEventMask(1) << DockSwipe.eventType,
            callback: { _, type, event, context in
                guard let context else { return Unmanaged.passUnretained(event) }
                let tap = Unmanaged<MirrorDockSwipeTap>.fromOpaque(context).takeUnretainedValue()
                let isDisabled = type == .tapDisabledByTimeout || type == .tapDisabledByUserInput
                let isVerticalSwipe = type.rawValue == DockSwipe.eventType
                    && event.getIntegerValueField(.eventSourceUnixProcessID) == 0
                    && event.getIntegerValueField(DockSwipe.hidType) == DockSwipe.dockSwipe
                    && event.getIntegerValueField(DockSwipe.motion) == DockSwipe.vertical
                guard isDisabled || isVerticalSwipe else { return Unmanaged.passUnretained(event) }
                let primaryPhase = event.getIntegerValueField(DockSwipe.phase)
                let phase = primaryPhase == 0 ? event.getIntegerValueField(DockSwipe.phaseAlias) : primaryPhase
                // The tap source is installed on the main run loop.
                let suppress = MainActor.assumeIsolated {
                    tap.filter(phase: phase, isDisabled: isDisabled)
                }
                return suppress ? nil : Unmanaged.passUnretained(event)
            },
            userInfo: Unmanaged.passUnretained(self).toOpaque()
        ) else { return false }
        guard let runLoopSource = CFMachPortCreateRunLoopSource(nil, tap, 0) else {
            CFMachPortInvalidate(tap)
            return false
        }
        port = tap
        source = runLoopSource
        CFRunLoopAddSource(CFRunLoopGetMain(), runLoopSource, .commonModes)
        CGEvent.tapEnable(tap: tap, enable: true)
        return true
    }

    func stop() {
        if let source { CFRunLoopRemoveSource(CFRunLoopGetMain(), source, .commonModes) }
        if let port { CFMachPortInvalidate(port) }
        source = nil
        port = nil
        captured = false
    }

    private func filter(phase: Int64, isDisabled: Bool) -> Bool {
        if isDisabled {
            captured = false
            if let port { CGEvent.tapEnable(tap: port, enable: true) }
            return false
        }
        switch phase {
        case 1: // Began. AppKit's companion touch events continue to drive phone navigation.
            captured = shouldCapture()
        case 2: // Changed.
            break
        case 4, 8: // Ended or cancelled. Suppress the tail of an already captured swipe.
            defer { captured = false }
            return captured
        default:
            return false
        }
        return captured
    }
}
