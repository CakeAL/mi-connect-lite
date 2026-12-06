import CoreBluetooth
import Foundation

public struct BleLyraHint: Equatable, Sendable {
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

    /// Parses HyperOS 24+ byte `FC66` BLE service data carrying local IP and UDP/KCP port.
    ///
    /// Layout:
    /// - `bytes[0] == 0x02`
    /// - `bytes[2]` = device type
    /// - `bytes[3..7]` = 4-byte short DID
    /// - `bytes[7..9]` = 2-byte account hash
    /// - `bytes[18..22]` = IPv4 octets
    /// - `bytes[22..24]` = big-endian UDP/KCP port
    public static func parseFC66(_ data: Data) -> BleLyraHint? {
        let bytes = [UInt8](data)
        guard bytes.count >= 24, bytes[0] == 0x02 else {
            return nil
        }

        let did = String(format: "%02X%02X%02X%02X", bytes[3], bytes[4], bytes[5], bytes[6])
        guard did != "00000000" else {
            return nil
        }

        let uidHashHex = String(format: "%02X%02X", bytes[7], bytes[8])
        let a = bytes[18]
        let b = bytes[19]
        let c = bytes[20]
        let d = bytes[21]
        guard a != 0, a != 127, a < 224 else {
            return nil
        }

        let port = (UInt16(bytes[22]) << 8) | UInt16(bytes[23])
        guard port != 0 else {
            return nil
        }

        return BleLyraHint(
            did: did,
            uidHashHex: uidHashHex,
            ip: "\(a).\(b).\(c).\(d)",
            port: port,
            deviceType: bytes[2]
        )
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
