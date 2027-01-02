import CoreWLAN
import Foundation
import Network

/// Manages macOS `CoreWLAN` Group Client (GC) joins for cross-LAN / AP-isolated
/// Wi-Fi Direct GO groups and experimental phone cellular hotspot sharing.
///
/// Strictly enforces the shared Rust `P2pUpgradePolicy`: whenever LAN UDP/KCP
/// direct connectivity works, `joinIfAuthorized(...)` refuses to switch Wi-Fi
/// or interrupt the active network.
public final class WifiDirectJoinManager: @unchecked Sendable {
    public enum JoinError: Error, LocalizedError {
        case policyDenied(reason: String)
        case noWifiInterface
        case locationPermissionRequired
        case networkNotFound(ssid: String)
        case associationFailed(String)

        public var errorDescription: String? {
            switch self {
            case let .policyDenied(reason):
                return "当前网络可直连或未满足蓝牙条件，已跳过 P2P 切换 (\(reason))"
            case .noWifiInterface:
                return "此 Mac 没有可用的 Wi-Fi 接口"
            case .locationPermissionRequired:
                return "需要「定位服务」权限以读取并恢复原 Wi-Fi 名称"
            case let .networkNotFound(ssid):
                return "未扫描到目标网络: \(ssid)"
            case let .associationFailed(msg):
                return "加入直连网络失败: \(msg)"
            }
        }
    }

    private let lock = NSLock()
    private var previousSSID: String?
    private var ethernetActive = false
    private let monitorQueue = DispatchQueue(label: "com.cakeal.miconnectlite.wifi-monitor")
    private var pathMonitor: NWPathMonitor?

    public init() {}

    /// Starts observing whether wired Ethernet is active so Ethernet hosts never
    /// disconnect their primary LAN route.
    public func startPathMonitoring() {
        lock.lock()
        guard pathMonitor == nil else {
            lock.unlock()
            return
        }
        let monitor = NWPathMonitor(requiredInterfaceType: .wiredEthernet)
        pathMonitor = monitor
        lock.unlock()

        monitor.pathUpdateHandler = { [weak self] path in
            guard let self else { return }
            self.lock.lock()
            self.ethernetActive = (path.status == .satisfied)
            self.lock.unlock()
        }
        monitor.start(queue: monitorQueue)
    }

    public func stopPathMonitoring() {
        lock.lock()
        let monitor = pathMonitor
        pathMonitor = nil
        lock.unlock()
        monitor?.cancel()
    }

    public var isEthernetActive: Bool {
        lock.lock()
        defer { lock.unlock() }
        return ethernetActive
    }

    /// Joins a peer Wi-Fi Direct GO (`ssid` / `password`) ONLY if the shared
    /// Rust LAN-first `P2pUpgradePolicy` explicitly authorizes the upgrade.
    public func joinPeerGroupIfAuthorized(
        input: P2pUpgradeInput,
        ssid: String,
        password: String
    ) throws -> P2pUpgradeDecision {
        let decision = RustCore.evaluateP2pUpgrade(input)
        guard decision.shouldUpgrade else {
            throw JoinError.policyDenied(reason: decision.reason)
        }
        try joinWifiNetwork(ssid: ssid, password: password)
        return decision
    }

    /// Experimental hook for `LyraAccountApService` cellular hotspot joining
    /// (gated by experimental flag; never called by default UI).
    public func joinExperimentalHotspot(ssid: String, password: String) throws {
        try joinWifiNetwork(ssid: ssid, password: password)
    }

    /// Restores the previously associated Wi-Fi SSID when running Wi-Fi-only.
    public func restorePreviousWifiIfNeeded() {
        lock.lock()
        let saved = previousSSID
        let hasEthernet = ethernetActive
        previousSSID = nil
        lock.unlock()

        guard !hasEthernet, let saved, !saved.isEmpty,
              let iface = CWWiFiClient.shared().interface()
        else {
            return
        }
        if let matches = try? iface.scanForNetworks(withSSID: Data(saved.utf8)),
           let target = matches.first
        {
            try? iface.associate(to: target, password: nil)
        }
    }

    private func joinWifiNetwork(ssid: String, password: String) throws {
        guard let iface = CWWiFiClient.shared().interface() else {
            throw JoinError.noWifiInterface
        }
        let prior = iface.ssid()
        lock.lock()
        if previousSSID == nil && !ethernetActive {
            previousSSID = prior
        }
        lock.unlock()

        let networks: Set<CWNetwork>
        do {
            networks = try iface.scanForNetworks(withSSID: Data(ssid.utf8))
        } catch {
            throw JoinError.associationFailed(error.localizedDescription)
        }
        guard let target = networks.first else {
            throw JoinError.networkNotFound(ssid: ssid)
        }
        do {
            try iface.associate(to: target, password: password.isEmpty ? nil : password)
        } catch {
            throw JoinError.associationFailed(error.localizedDescription)
        }
    }
}
