import CoreBluetooth
import Foundation

/// Bidirectional pairing-free BLE GATT transport aligned with official Xiaomi
/// Lyra UUIDs (`0xFCC0` / `00000001-09da-...` / `00000002-09da-...`) retrieved
/// from Rust (`RustCore.bleGattUuids()`).
///
/// Only activated for out-of-band link upgrade when the shared Rust
/// `P2pUpgradePolicy` permits upgrade (cross-LAN / AP isolation + mutual BLE).
public final class BleTransportManager: NSObject, @unchecked Sendable {
    public enum State: String, Sendable {
        case idle
        case advertising
        case scanning
        case connected
        case unavailable
    }

    private let uuids: BleGattUuids
    private let serviceUuid: CBUUID
    private let readCharUuid: CBUUID
    private let writeCharUuid: CBUUID
    private let queue = DispatchQueue(label: "com.cakeal.miconnectlite.ble-transport")
    private var peripheralManager: CBPeripheralManager?
    private var centralManager: CBCentralManager?
    private var readCharacteristic: CBMutableCharacteristic?
    private var stateLock = NSLock()
    private var currentState: State = .idle

    public var onFrameReceived: (@Sendable (Data) -> Void)?

    public init(uuids: BleGattUuids = RustCore.bleGattUuids()) {
        self.uuids = uuids
        self.serviceUuid = CBUUID(string: uuids.gattServiceUuid)
        self.readCharUuid = CBUUID(string: uuids.readCharacteristicUuid)
        self.writeCharUuid = CBUUID(string: uuids.writeCharacteristicUuid)
        super.init()
    }

    public var state: State {
        stateLock.lock()
        defer { stateLock.unlock() }
        return currentState
    }

    private func setState(_ next: State) {
        stateLock.lock()
        currentState = next
        stateLock.unlock()
    }

    /// Starts peripheral GATT advertising (`0xFCC0`) when Bluetooth is authorized.
    public func startPeripheralAdvertising() {
        let auth = CBPeripheralManager.authorization
        if auth == .denied || auth == .restricted {
            setState(.unavailable)
            return
        }
        queue.async { [weak self] in
            guard let self else { return }
            if self.peripheralManager == nil {
                self.peripheralManager = CBPeripheralManager(delegate: self, queue: self.queue)
            } else if self.peripheralManager?.state == .poweredOn {
                self.publishServiceAndAdvertise()
            }
        }
    }

    /// Stops all GATT advertising and scanning cleanly.
    public func stop() {
        queue.async { [weak self] in
            guard let self else { return }
            self.peripheralManager?.stopAdvertising()
            self.peripheralManager?.removeAllServices()
            self.centralManager?.stopScan()
            self.readCharacteristic = nil
            self.setState(.idle)
        }
    }

    private func publishServiceAndAdvertise() {
        guard let peripheral = peripheralManager, peripheral.state == .poweredOn else { return }
        peripheral.removeAllServices()
        let readChar = CBMutableCharacteristic(
            type: readCharUuid,
            properties: [.read, .notify],
            value: nil,
            permissions: [.readable]
        )
        let writeChar = CBMutableCharacteristic(
            type: writeCharUuid,
            properties: [.write, .writeWithoutResponse],
            value: nil,
            permissions: [.writeable]
        )
        let service = CBMutableService(type: serviceUuid, primary: true)
        service.characteristics = [readChar, writeChar]
        readCharacteristic = readChar
        peripheral.add(service)
        peripheral.startAdvertising([
            CBAdvertisementDataServiceUUIDsKey: [serviceUuid],
        ])
        setState(.advertising)
    }
}

extension BleTransportManager: CBPeripheralManagerDelegate {
    public func peripheralManagerDidUpdateState(_ peripheral: CBPeripheralManager) {
        switch peripheral.state {
        case .poweredOn:
            publishServiceAndAdvertise()
        case .unauthorized, .unsupported, .poweredOff:
            setState(.unavailable)
        case .unknown, .resetting:
            break
        @unknown default:
            setState(.unavailable)
        }
    }

    public func peripheralManager(
        _ peripheral: CBPeripheralManager,
        didReceiveWrite requests: [CBATTRequest]
    ) {
        for req in requests {
            if req.characteristic.uuid == writeCharUuid, let value = req.value, !value.isEmpty {
                onFrameReceived?(value)
            }
            peripheral.respond(to: req, withResult: .success)
        }
    }
}

extension BleTransportManager: CBCentralManagerDelegate {
    public func centralManagerDidUpdateState(_ central: CBCentralManager) {
        if central.state == .poweredOn {
            setState(.scanning)
        } else if central.state == .unauthorized || central.state == .unsupported || central.state == .poweredOff {
            setState(.unavailable)
        }
    }
}
