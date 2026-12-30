import AppKit
import MiConnectCore

/// Filters the private vertical Dock gesture within the focused mirror canvas.
@MainActor
final class MirrorDockSwipeTap {
    private enum DockSwipe {
        static let eventType: UInt32 = 30
        static let companionType: UInt32 = 29
        static let eventTypeField = CGEventField(rawValue: 55)!
        static let hidType = CGEventField(rawValue: 110)!
        static let motion = CGEventField(rawValue: 123)!
        static let progress = CGEventField(rawValue: 124)!
        static let phase = CGEventField(rawValue: 132)!
        static let phaseAlias = CGEventField(rawValue: 134)!
        static let dockSwipe: Int64 = 23
        static let vertical: Int64 = 2
    }

    private let beginCapture: @MainActor (Int?) -> Bool
    private let onNavigation: @MainActor (MirrorCommandType) -> Void
    private let endCapture: @MainActor () -> Void
    private var port: CFMachPort?
    private var source: CFRunLoopSource?
    private var navigation: MirrorCapturedNavigation?
    private var captureStartedAt: TimeInterval = 0
    private var contacts: MirrorTrackpadContacts?

    init(
        beginCapture: @escaping @MainActor (Int?) -> Bool,
        onNavigation: @escaping @MainActor (MirrorCommandType) -> Void,
        endCapture: @escaping @MainActor () -> Void
    ) {
        self.beginCapture = beginCapture
        self.onNavigation = onNavigation
        self.endCapture = endCapture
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
                let motion = event.getIntegerValueField(DockSwipe.motion)
                let isVertical = motion == DockSwipe.vertical
                let isHardware = event.getIntegerValueField(.eventSourceUnixProcessID) == 0
                let isDockSwipe = (type.rawValue == DockSwipe.eventType || eventType == DockSwipe.eventType)
                    && isHardware && hidType == DockSwipe.dockSwipe
                // Pass through the separate digitizer events used by the canvas for NSTouch delivery.
                let isCompanion = (type.rawValue == DockSwipe.companionType || eventType == DockSwipe.companionType)
                    && isHardware && (hidType == 0 || (hidType == DockSwipe.dockSwipe && isVertical))
                let primaryPhase = event.getIntegerValueField(DockSwipe.phase)
                let phase = primaryPhase == 0 ? event.getIntegerValueField(DockSwipe.phaseAlias) : primaryPhase
                // The final event can clear the axis. It still ends a capture already in progress.
                let isVerticalSwipe = isDockSwipe && (isVertical || (motion == 0 && (phase == 4 || phase == 8)))
                guard isDisabled || isVerticalSwipe || isCompanion else { return Unmanaged.passUnretained(event) }
                let progress = event.getDoubleValueField(DockSwipe.progress)
                // The tap source is installed on the main run loop.
                let suppress = MainActor.assumeIsolated {
                    tap.filter(phase: phase, progress: progress, isDisabled: isDisabled, isCompanion: isCompanion && !isVerticalSwipe)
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
        finishCapture()
    }

    private func finishCapture() {
        guard navigation != nil else { return }
        navigation = nil
        captureStartedAt = 0
        endCapture()
    }

    private func filter(phase: Int64, progress: Double, isDisabled: Bool, isCompanion: Bool) -> Bool {
        if isDisabled {
            finishCapture()
            if let port { CGEvent.tapEnable(tap: port, enable: true) }
            return false
        }
        if navigation != nil,
           !NSApp.isActive || ProcessInfo.processInfo.systemUptime - captureStartedAt > 1.5
        {
            // Never suppress companion digitizer events indefinitely if the end phase was dropped.
            finishCapture()
        }
        if isCompanion { return navigation != nil }
        switch phase {
        case 1:
            finishCapture()
            guard beginCapture(contacts?.fingerCount) else { return false }
            captureStartedAt = ProcessInfo.processInfo.systemUptime
            navigation = MirrorCapturedNavigation()
        case 2, 4:
            guard navigation != nil else { return false }
            if let command = navigation?.update(travel: contacts?.verticalTravel, progress: progress, ended: phase == 4) {
                onNavigation(command)
            }
            if phase == 4 { finishCapture() }
        case 8:
            guard navigation != nil else { return false }
            finishCapture()
        default:
            return false
        }
        return true
    }
}
