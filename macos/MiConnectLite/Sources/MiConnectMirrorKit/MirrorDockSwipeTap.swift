import AppKit

/// Filters the private vertical Dock gesture within the focused mirror canvas.
@MainActor
final class MirrorDockSwipeTap {
    private enum DockSwipe {
        static let eventType: UInt32 = 30
        static let companionType: UInt32 = 29
        static let eventTypeField = CGEventField(rawValue: 55)!
        static let hidType = CGEventField(rawValue: 110)!
        static let motion = CGEventField(rawValue: 123)!
        static let phase = CGEventField(rawValue: 132)!
        static let phaseAlias = CGEventField(rawValue: 134)!
        static let dockSwipe: Int64 = 23
        static let vertical: Int64 = 2
    }

    private let shouldCapture: @MainActor (Int?) -> Bool
    private var port: CFMachPort?
    private var source: CFRunLoopSource?
    private var captured = false
    private var contacts: MirrorTrackpadContacts?

    init(shouldCapture: @escaping @MainActor (Int?) -> Bool) {
        self.shouldCapture = shouldCapture
    }

    var isEnabled: Bool {
        port.map { CGEvent.tapIsEnabled(tap: $0) } ?? false
    }

    @discardableResult
    func start() -> Bool {
        if isEnabled { return true }
        stop()
        guard let tap = CGEvent.tapCreate(
            tap: .cgSessionEventTap,
            place: .headInsertEventTap,
            options: .defaultTap,
            eventsOfInterest: (CGEventMask(1) << DockSwipe.eventType) | (CGEventMask(1) << DockSwipe.companionType),
            callback: { _, type, event, context in
                guard let context else { return Unmanaged.passUnretained(event) }
                let tap = Unmanaged<MirrorDockSwipeTap>.fromOpaque(context).takeUnretainedValue()
                let isDisabled = type == .tapDisabledByTimeout || type == .tapDisabledByUserInput
                let eventType = event.getIntegerValueField(DockSwipe.eventTypeField)
                let hidType = event.getIntegerValueField(DockSwipe.hidType)
                let isVertical = event.getIntegerValueField(DockSwipe.motion) == DockSwipe.vertical
                let isHardware = event.getIntegerValueField(.eventSourceUnixProcessID) == 0
                let isVerticalSwipe = (type.rawValue == DockSwipe.eventType || eventType == DockSwipe.eventType)
                    && isHardware && hidType == DockSwipe.dockSwipe && isVertical
                // Pass through the separate digitizer events used by the canvas for NSTouch delivery.
                let isCompanion = (type.rawValue == DockSwipe.companionType || eventType == DockSwipe.companionType)
                    && isHardware && (hidType == 0 || (hidType == DockSwipe.dockSwipe && isVertical))
                guard isDisabled || isVerticalSwipe || isCompanion else { return Unmanaged.passUnretained(event) }
                let primaryPhase = event.getIntegerValueField(DockSwipe.phase)
                let phase = primaryPhase == 0 ? event.getIntegerValueField(DockSwipe.phaseAlias) : primaryPhase
                // The tap source is installed on the main run loop.
                let suppress = MainActor.assumeIsolated {
                    tap.filter(phase: phase, isDisabled: isDisabled, isCompanion: isCompanion && !isVerticalSwipe)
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

    func setContactTracking(_ active: Bool) {
        if active && isEnabled {
            if contacts == nil { contacts = MirrorTrackpadContacts() }
        } else {
            contacts = nil
        }
    }

    func stop() {
        setContactTracking(false)
        if let source { CFRunLoopRemoveSource(CFRunLoopGetMain(), source, .commonModes) }
        if let port { CFMachPortInvalidate(port) }
        source = nil
        port = nil
        captured = false
    }

    private func filter(phase: Int64, isDisabled: Bool, isCompanion: Bool) -> Bool {
        if isDisabled {
            captured = false
            if let port { CGEvent.tapEnable(tap: port, enable: true) }
            return false
        }
        if isCompanion { return captured }
        switch phase {
        case 1: // Began.
            captured = shouldCapture(contacts?.fingerCount)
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
