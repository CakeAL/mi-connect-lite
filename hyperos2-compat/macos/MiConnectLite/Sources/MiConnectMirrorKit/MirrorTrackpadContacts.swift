import AppKit
import os

/// Reads the contact count before AppKit delivers the corresponding NSTouch events.
final class MirrorTrackpadContacts {
    private struct Sample: Sendable {
        var count = 0
        var time: TimeInterval = 0
        var startY = 0.0
        var travelY = 0.0
        var threeFingerTime: TimeInterval = 0
    }

    private typealias Callback = @convention(c) (OpaquePointer, UnsafeRawPointer?, Int, Double, Int) -> Void
    private typealias CreateList = @convention(c) () -> Unmanaged<CFArray>?
    private typealias Register = @convention(c) (OpaquePointer, Callback) -> Void
    private typealias Start = @convention(c) (OpaquePointer, Int32) -> Int32
    private typealias Stop = @convention(c) (OpaquePointer) -> Int32
    private static let samples = OSAllocatedUnfairLock(initialState: [UInt: Sample]())

    private let framework: UnsafeMutableRawPointer
    private let unregister: Register
    private let stopDevice: Stop
    private let deviceList: CFArray
    private let devices: [OpaquePointer]

    private static let receiveFrame: Callback = { device, contacts, count, _, _ in
        guard (0...32).contains(count), count == 0 || contacts != nil else { return }
        var touching = 0
        var sumY = 0.0
        if let contacts {
            // MTTouch has a 96-byte stride, with state at byte 20 and normalized Y at byte 36.
            for index in 0..<count {
                let contact = contacts.advanced(by: 96 * index)
                let state = contact.load(fromByteOffset: 20, as: UInt32.self)
                if state == 3 || state == 4 {
                    touching += 1
                    sumY += Double(contact.load(fromByteOffset: 36, as: Float.self))
                }
            }
        }
        let key = UInt(bitPattern: device)
        let countInContact = touching
        let centerY = sumY / 3
        let time = ProcessInfo.processInfo.systemUptime
        samples.withLock {
            var sample = $0[key, default: Sample()]
            if countInContact == 3, centerY.isFinite, (0...1).contains(centerY) {
                if sample.count != 3 || time - sample.time >= 0.15 { sample.startY = centerY }
                sample.travelY = centerY - sample.startY
                sample.threeFingerTime = time
            } else if countInContact > 3 {
                sample.threeFingerTime = 0
            }
            sample.count = countInContact
            sample.time = time
            $0[key] = sample
        }
    }

    init?() {
        let path = "/System/Library/PrivateFrameworks/MultitouchSupport.framework/MultitouchSupport"
        guard let framework = dlopen(path, RTLD_LOCAL | RTLD_LAZY) else { return nil }
        func symbol<T>(_ name: String, as type: T.Type) -> T? {
            dlsym(framework, name).map { unsafeBitCast($0, to: type) }
        }
        guard let createList = symbol("MTDeviceCreateList", as: CreateList.self),
              let register = symbol("MTRegisterContactFrameCallback", as: Register.self),
              let unregister = symbol("MTUnregisterContactFrameCallback", as: Register.self),
              let start = symbol("MTDeviceStart", as: Start.self),
              let stop = symbol("MTDeviceStop", as: Stop.self),
              let deviceList = createList()?.takeRetainedValue()
        else {
            dlclose(framework)
            return nil
        }
        var started: [OpaquePointer] = []
        for index in 0..<CFArrayGetCount(deviceList) {
            guard let value = CFArrayGetValueAtIndex(deviceList, index) else { continue }
            let device = OpaquePointer(value)
            register(device, Self.receiveFrame)
            if start(device, 0) == 0 {
                started.append(device)
            } else {
                unregister(device, Self.receiveFrame)
            }
        }
        self.framework = framework
        self.unregister = unregister
        self.stopDevice = stop
        self.deviceList = deviceList
        self.devices = started
    }

    var fingerCount: Int? {
        recentSamples.map(\.count).max()
    }

    var verticalTravel: Double? {
        let time = ProcessInfo.processInfo.systemUptime
        // The Dock's ended event may arrive just after the fingers lift.
        return recentSamples.filter { time - $0.threeFingerTime < 0.15 }
            .max { $0.threeFingerTime < $1.threeFingerTime }?.travelY
    }

    private var recentSamples: [Sample] {
        let time = ProcessInfo.processInfo.systemUptime
        let keys = devices.map { UInt(bitPattern: $0) }
        return Self.samples.withLock { samples in
            keys.compactMap { samples[$0] }.filter { time - $0.time < 0.15 }
        }
    }

    deinit {
        for device in devices {
            unregister(device, Self.receiveFrame)
        }
        let deviceBits = devices.map { UInt(bitPattern: $0) }
        let stopBits = unsafeBitCast(stopDevice, to: UInt.self)
        let listBits = UInt(bitPattern: Unmanaged.passRetained(deviceList).toOpaque())
        let fwBits = UInt(bitPattern: framework)
        Self.samples.withLock { $0.removeAll() }
        // Delay MTDeviceStop briefly after unregistering so MultitouchSupport's
        // internal threads finish draining callbacks before teardown.
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.05) {
            if let stopPtr = UnsafeRawPointer(bitPattern: stopBits) {
                let stop = unsafeBitCast(stopPtr, to: Stop.self)
                for bits in deviceBits {
                    if let ptr = OpaquePointer(bitPattern: bits) {
                        _ = stop(ptr)
                    }
                }
            }
            if let rawList = UnsafeMutableRawPointer(bitPattern: listBits) {
                Unmanaged<CFArray>.fromOpaque(rawList).release()
            }
            if let fw = UnsafeMutableRawPointer(bitPattern: fwBits) {
                dlclose(fw)
            }
        }
    }
}
