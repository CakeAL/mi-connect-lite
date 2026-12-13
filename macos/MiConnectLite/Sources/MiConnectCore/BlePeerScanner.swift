import CoreBluetooth
import Foundation

public struct BleLyraHint: Codable, Equatable, Sendable {
    public let did: String
    public let uidHashHex: String
    public let ip: String
    public let port: UInt16
    public let deviceType: UInt8

    public var socketAddress: String { "\(ip):\(port)" }

    public init(did: String, uidHashHex: String, ip: String, port: UInt16, deviceType: UInt8) {
        self.did = did
        self.uidHashHex = uidHashHex
        self.ip = ip
        self.port = port
        self.deviceType = deviceType
    }
}

public enum XiaomiBleAdvertParser {
    public static let serviceUuidString = "FC66"

    public static func parseFC66(_ data: Data) -> BleLyraHint? {
        RustCore.parseFC66(data)
    }
}

public final class BlePeerScanner: NSObject, CBCentralManagerDelegate, @unchecked Sendable {
    private static let hintTtl: TimeInterval = 120

    private let fc66Uuid = CBUUID(string: XiaomiBleAdvertParser.serviceUuidString)
    private let queue = DispatchQueue(label: "com.cakeal.miconnectlite.ble")
    private var centralManager: CBCentralManager?
    private var recentHints: [String: (hint: BleLyraHint, seenAt: Date)] = [:]
    private var pendingContinuation: CheckedContinuation<[BleLyraHint], Never>?
    private var scanTimer: DispatchSourceTimer?
    private var pendingScan = false
    private var firedReady = false
    private var isScanning = false

    private let readyLock = NSLock()
    private var readyHandler: (@Sendable () -> Void)?

    public var onBecameReady: (@Sendable () -> Void)? {
        get {
            readyLock.lock()
            defer { readyLock.unlock() }
            return readyHandler
        }
        set {
            readyLock.lock()
            readyHandler = newValue
            readyLock.unlock()
        }
    }

    public func scanBriefly(duration: TimeInterval = 1.6) async -> [BleLyraHint] {
        let auth = CBCentralManager.authorization
        if auth == .denied || auth == .restricted {
            return []
        }

        let clampedDuration = min(max(duration, 0.4), 4.0)
        return await withCheckedContinuation { continuation in
            queue.async { [weak self] in
                guard let self else {
                    continuation.resume(returning: [])
                    return
                }

                // Finish any superseded waiter before starting a fresh scan window.
                if let previous = self.pendingContinuation {
                    self.pendingContinuation = nil
                    self.scanTimer?.cancel()
                    self.scanTimer = nil
                    previous.resume(returning: self.sortedValidHints())
                }

                if self.centralManager == nil {
                    self.centralManager = CBCentralManager(
                        delegate: self,
                        queue: self.queue,
                        options: [CBCentralManagerOptionShowPowerAlertKey: false]
                    )
                }

                guard let central = self.centralManager else {
                    continuation.resume(returning: [])
                    return
                }

                self.pendingContinuation = continuation
                switch central.state {
                case .poweredOn:
                    self.startScanning(on: central)
                case .unknown, .resetting:
                    self.pendingScan = true
                default:
                    self.finishScanLocked(stopCentral: false)
                    return
                }

                let timer = DispatchSource.makeTimerSource(queue: self.queue)
                timer.schedule(deadline: .now() + clampedDuration)
                timer.setEventHandler { [weak self] in
                    self?.finishScanLocked(stopCentral: true)
                }
                self.scanTimer = timer
                timer.resume()
            }
        }
    }

    public func stop() {
        queue.async { [weak self] in
            self?.finishScanLocked(stopCentral: true)
        }
    }

    private func startScanning(on central: CBCentralManager) {
        pendingScan = false
        guard !isScanning else { return }
        isScanning = true
        // Pass nil for services: CoreBluetooth filters out 0x16 FC66 Service Data if filtered by CBUUID.
        central.scanForPeripherals(
            withServices: nil,
            options: [CBCentralManagerScanOptionAllowDuplicatesKey: true]
        )
    }

    private func finishScanLocked(stopCentral: Bool) {
        pendingScan = false
        scanTimer?.cancel()
        scanTimer = nil
        if stopCentral, isScanning, let central = centralManager, central.state == .poweredOn {
            central.stopScan()
        }
        isScanning = false
        if let continuation = pendingContinuation {
            pendingContinuation = nil
            continuation.resume(returning: sortedValidHints())
        }
    }

    private func sortedValidHints(now: Date = Date()) -> [BleLyraHint] {
        recentHints = recentHints.filter { now.timeIntervalSince($0.value.seenAt) <= Self.hintTtl }
        return recentHints.values
            .map(\.hint)
            .sorted { lhs, rhs in
                if lhs.did != rhs.did { return lhs.did < rhs.did }
                return lhs.socketAddress < rhs.socketAddress
            }
    }

    public func centralManagerDidUpdateState(_ central: CBCentralManager) {
        switch central.state {
        case .poweredOn:
            if pendingScan {
                startScanning(on: central)
            }
            if !firedReady {
                firedReady = true
                let handler = onBecameReady
                if let handler {
                    DispatchQueue.main.async {
                        handler()
                    }
                }
            }
        case .unauthorized, .unsupported, .poweredOff:
            isScanning = false
            finishScanLocked(stopCentral: false)
        case .unknown, .resetting:
            break
        @unknown default:
            finishScanLocked(stopCentral: false)
        }
    }

    public func centralManager(
        _ central: CBCentralManager,
        didDiscover peripheral: CBPeripheral,
        advertisementData: [String: Any],
        rssi RSSI: NSNumber
    ) {
        guard let svcData = advertisementData[CBAdvertisementDataServiceDataKey] as? [CBUUID: Data],
              let payload = svcData[fc66Uuid],
              let hint = XiaomiBleAdvertParser.parseFC66(payload)
        else {
            return
        }
        recentHints[hint.did] = (hint: hint, seenAt: Date())
    }
}
