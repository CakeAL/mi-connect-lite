import AppKit
import os

/// Reads the contact count before AppKit delivers the corresponding NSTouch events.
final class MirrorTrackpadContacts {
    private struct Sample: Sendable {
        var count: Int
        var time: TimeInterval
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
        if let contacts {
            // MTTouch has a 96-byte stride on both 64-bit architectures; state is at byte 20.
            for index in 0..<count {
                let state = contacts.load(fromByteOffset: 96 * index + 20, as: UInt32.self)
                if state == 3 || state == 4 { touching += 1 }
            }
        }
        let key = UInt(bitPattern: device)
        let sample = Sample(count: touching, time: ProcessInfo.processInfo.systemUptime)
        samples.withLock { $0[key] = sample }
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
        let time = ProcessInfo.processInfo.systemUptime
        let keys = devices.map { UInt(bitPattern: $0) }
        return Self.samples.withLock { samples in
            keys.compactMap { samples[$0] }.filter { time - $0.time < 0.15 }.map(\.count).max()
        }
    }

    deinit {
        for device in devices {
            unregister(device, Self.receiveFrame)
            _ = stopDevice(device)
        }
        withExtendedLifetime(deviceList) {
            Self.samples.withLock { $0.removeAll() }
        }
        dlclose(framework)
    }
}
