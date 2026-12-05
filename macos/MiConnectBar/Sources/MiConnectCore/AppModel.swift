import AppKit
import Foundation
import SwiftUI

public struct TransferItem: Identifiable, Sendable {
    public enum Direction: Sendable {
        case incoming
        case outgoing
    }

    public enum Status: Sendable {
        case success
        case failed(String)
    }

    public let id = UUID()
    public let direction: Direction
    public let title: String
    public let detail: String
    public let bytes: UInt64
    public let path: String?
    public let timestamp: Date
    public let status: Status
}

public struct ClipboardLogItem: Identifiable, Sendable {
    public enum Direction: Sendable {
        case incoming
        case outgoing
    }

    public let id = UUID()
    public let direction: Direction
    public let summary: String
    public let detail: String
    public let timestamp: Date
}

public enum QrLoginState: Sendable, Equatable {
    case idle
    case starting
    case waitingScan(session: QrLoginSession, remainingSeconds: Int)
    case enrolling
    case failed(String)
}

@MainActor
public final class AppModel: ObservableObject {
    @Published public var deviceName: String {
        didSet { UserDefaults.standard.set(deviceName, forKey: Keys.deviceName) }
    }
    @Published public var inboxDir: String {
        didSet { UserDefaults.standard.set(inboxDir, forKey: Keys.inboxDir) }
    }
    @Published public var autoAccept: Bool {
        didSet { UserDefaults.standard.set(autoAccept, forKey: Keys.autoAccept) }
    }
    @Published public var clipboardEnabled: Bool {
        didSet { UserDefaults.standard.set(clipboardEnabled, forKey: Keys.clipboardEnabled) }
    }
    @Published public var useAccount: Bool {
        didSet { UserDefaults.standard.set(useAccount, forKey: Keys.useAccount) }
    }
    @Published public var dragAutoPopupEnabled: Bool {
        didSet { UserDefaults.standard.set(dragAutoPopupEnabled, forKey: Keys.dragAutoPopupEnabled) }
    }
    @Published public var notificationsEnabled: Bool {
        didSet { UserDefaults.standard.set(notificationsEnabled, forKey: Keys.notificationsEnabled) }
    }
    @Published public var pinnedPeerAddress: String? {
        didSet { UserDefaults.standard.set(pinnedPeerAddress, forKey: Keys.pinnedPeerAddress) }
    }

    @Published public private(set) var accountStatus: AccountStatus?
    @Published public private(set) var serviceStatus: ServiceStatus?
    @Published public private(set) var peers: [DiscoveredPeer] = []
    @Published public private(set) var transfers: [TransferItem] = []
    @Published public private(set) var clipboardLogs: [ClipboardLogItem] = []
    @Published public private(set) var qrState: QrLoginState = .idle
    @Published public private(set) var isDiscovering = false
    @Published public private(set) var isSending = false
    @Published public private(set) var isServiceTransitioning = false
    @Published public var bannerMessage: String?
    @Published public var bannerIsError = false

    private var service: ManagedNativeService?
    private var pollTask: Task<Void, Never>?
    private var qrTask: Task<Void, Never>?
    private var qrCountdownTask: Task<Void, Never>?
    private var peerPollCounter = 0

    private enum Keys {
        static let deviceName = "mcl.deviceName"
        static let inboxDir = "mcl.inboxDir"
        static let autoAccept = "mcl.autoAccept"
        static let clipboardEnabled = "mcl.clipboardEnabled"
        static let useAccount = "mcl.useAccount"
        static let dragAutoPopupEnabled = "mcl.dragAutoPopupEnabled"
        static let notificationsEnabled = "mcl.notificationsEnabled"
        static let pinnedPeerAddress = "mcl.pinnedPeerAddress"
    }

    public init() {
        let defaults = UserDefaults.standard
        let defaultName = Host.current().localizedName ?? "MacBook"
        let defaultInbox = FileManager.default.homeDirectoryForCurrentUser
            .appendingPathComponent("Downloads")
            .path

        self.deviceName = defaults.string(forKey: Keys.deviceName) ?? defaultName
        self.inboxDir = defaults.string(forKey: Keys.inboxDir) ?? defaultInbox
        self.autoAccept = defaults.object(forKey: Keys.autoAccept) as? Bool ?? true
        self.clipboardEnabled = defaults.object(forKey: Keys.clipboardEnabled) as? Bool ?? true
        self.useAccount = defaults.object(forKey: Keys.useAccount) as? Bool ?? true
        self.dragAutoPopupEnabled = defaults.object(forKey: Keys.dragAutoPopupEnabled) as? Bool ?? true
        self.notificationsEnabled = defaults.object(forKey: Keys.notificationsEnabled) as? Bool ?? true
        self.pinnedPeerAddress = defaults.string(forKey: Keys.pinnedPeerAddress)
    }

    public var isServiceRunning: Bool {
        serviceStatus?.running == true
    }

    public var selectedPeer: DiscoveredPeer? {
        if let pinned = pinnedPeerAddress,
           let match = peers.first(where: { $0.socketAddress == pinned || $0.did == pinned })
        {
            return match
        }
        return peers.first(where: \.sameAccount) ?? peers.first
    }

    public func bootstrap() {
        NotificationHelper.requestPermissionIfBundled()
        refreshAccountStatus()
        startService()
        startPollingLoop()
        refreshPeers(timeoutMs: 1800)
    }

    public func shutdown() {
        pollTask?.cancel()
        pollTask = nil
        cancelQrLogin()
        let current = service
        service = nil
        current?.stop()
    }

    public func refreshAccountStatus() {
        Task.detached {
            let result = Result { try RustCore.accountStatus() }
            await MainActor.run {
                switch result {
                case let .success(status):
                    self.accountStatus = status
                case let .failure(error):
                    self.showBanner(error.localizedDescription, isError: true)
                }
            }
        }
    }

    public func startService() {
        guard !isServiceTransitioning else { return }
        isServiceTransitioning = true
        let config = ServiceConfig(
            deviceName: deviceName,
            inboxDir: inboxDir,
            autoAccept: autoAccept,
            clipboardEnabled: clipboardEnabled,
            useAccount: useAccount,
            port: 0
        )
        let oldService = service
        service = nil

        Task.detached {
            oldService?.stop()
            let started = Result { try ManagedNativeService(config: config) }
            await MainActor.run {
                self.isServiceTransitioning = false
                switch started {
                case let .success(handle):
                    self.service = handle
                    self.serviceStatus = try? handle.status()
                    self.bannerMessage = nil
                case let .failure(error):
                    self.serviceStatus = nil
                    self.showBanner("启动原生服务失败: \(error.localizedDescription)", isError: true)
                }
            }
        }
    }

    public func stopService() {
        guard !isServiceTransitioning else { return }
        isServiceTransitioning = true
        let current = service
        service = nil
        Task.detached {
            current?.stop()
            await MainActor.run {
                self.isServiceTransitioning = false
                self.serviceStatus = nil
            }
        }
    }

    public func restartService() {
        startService()
    }

    public func refreshPeers(timeoutMs: UInt32 = 2000) {
        guard !isDiscovering else { return }
        isDiscovering = true
        Task.detached {
            let result = Result { try RustCore.discoverPeers(timeoutMs: timeoutMs) }
            await MainActor.run {
                self.isDiscovering = false
                switch result {
                case let .success(found):
                    self.peers = found
                    if let pinned = self.pinnedPeerAddress,
                       !found.contains(where: { $0.socketAddress == pinned || $0.did == pinned })
                    {
                        self.pinnedPeerAddress = nil
                    }
                case let .failure(error):
                    self.showBanner("发现设备失败: \(error.localizedDescription)", isError: true)
                }
            }
        }
    }

    public func selectPeer(_ peer: DiscoveredPeer) {
        pinnedPeerAddress = peer.socketAddress
    }

    public func startQrLogin() {
        cancelQrLogin()
        qrState = .starting
        qrTask = Task.detached {
            do {
                let session = try RustCore.startQrLogin()
                if Task.isCancelled { return }
                await MainActor.run {
                    self.qrState = .waitingScan(
                        session: session,
                        remainingSeconds: Int(session.timeoutSecs)
                    )
                    self.startQrCountdown(session: session)
                }
                let updated = try RustCore.pollQrLogin(session: session, autoEnroll: true)
                if Task.isCancelled { return }
                await MainActor.run {
                    self.qrCountdownTask?.cancel()
                    self.qrCountdownTask = nil
                    self.accountStatus = updated
                    self.qrState = .idle
                    self.showBanner("小米账号登录成功，已自动签发设备证书", isError: false)
                    self.restartService()
                    self.refreshPeers(timeoutMs: 1800)
                }
            } catch {
                if Task.isCancelled { return }
                await MainActor.run {
                    self.qrCountdownTask?.cancel()
                    self.qrCountdownTask = nil
                    self.qrState = .failed(error.localizedDescription)
                }
            }
        }
    }

    public func cancelQrLogin() {
        qrTask?.cancel()
        qrTask = nil
        qrCountdownTask?.cancel()
        qrCountdownTask = nil
        if case .idle = qrState {
            return
        }
        qrState = .idle
    }

    public func enrollCert(force: Bool = false) {
        Task.detached {
            let result = Result { try RustCore.enrollCert(force: force) }
            await MainActor.run {
                switch result {
                case let .success(status):
                    self.accountStatus = status
                    self.showBanner("设备证书已签发/刷新", isError: false)
                    self.restartService()
                case let .failure(error):
                    self.showBanner("签发证书失败: \(error.localizedDescription)", isError: true)
                }
            }
        }
    }

    public func logout(removeCert: Bool = true) {
        Task.detached {
            let result = Result { try RustCore.logout(removeCert: removeCert) }
            await MainActor.run {
                switch result {
                case let .success(status):
                    self.accountStatus = status
                    self.showBanner("已退出小米账号并清除本地凭据", isError: false)
                    self.restartService()
                case let .failure(error):
                    self.showBanner("退出登录失败: \(error.localizedDescription)", isError: true)
                }
            }
        }
    }

    public func connectClipboard(to peer: DiscoveredPeer? = nil) {
        guard let service else {
            showBanner("请先启动后台服务再连接剪贴板", isError: true)
            return
        }
        let chosen = peer ?? selectedPeer
        guard let targetPeer = chosen else {
            showBanner("未发现可连接的小米设备，请先刷新设备列表", isError: true)
            return
        }
        let addr = targetPeer.socketAddress
        Task.detached {
            let result = Result { try service.connectClipboard(peerAddress: addr) }
            await MainActor.run {
                switch result {
                case let .success(status):
                    self.serviceStatus = status
                    self.showBanner("已发起剪贴板同步通道至 \(targetPeer.name)", isError: false)
                case let .failure(error):
                    self.showBanner("连接剪贴板失败: \(error.localizedDescription)", isError: true)
                }
            }
        }
    }

    public func disconnectClipboard() {
        guard let service else { return }
        Task.detached {
            let result = Result { try service.disconnectClipboard() }
            await MainActor.run {
                if case let .success(status) = result {
                    self.serviceStatus = status
                }
            }
        }
    }

    @discardableResult
    public func sendFiles(_ rawURLs: [URL], targetOverride: String? = nil) async -> Result<SendReport, Error> {
        let expanded = expandDroppedFileURLs(rawURLs)
        guard !expanded.isEmpty else {
            let err = RustCoreError.remote("没有可发送的常规文件")
            showBanner(err.localizedDescription, isError: true)
            return .failure(err)
        }

        isSending = true
        defer { isSending = false }

        let target = targetOverride ?? selectedPeer?.socketAddress
        let paths = expanded.map(\.path)
        let req = SendFilesRequest(
            target: target,
            deviceName: deviceName,
            files: paths,
            timeoutSecs: 120,
            useAccount: useAccount
        )

        let result: Result<SendReport, Error> = await Task.detached {
            Result { try RustCore.sendFiles(req) }
        }.value

        let title: String
        if expanded.count == 1 {
            title = expanded[0].lastPathComponent
        } else {
            title = "\(expanded[0].lastPathComponent) 等 \(expanded.count) 个文件"
        }

        switch result {
        case let .success(report):
            transfers.insert(
                TransferItem(
                    direction: .outgoing,
                    title: title,
                    detail: "已发送至 \(report.peerLabel)",
                    bytes: report.totalBytes,
                    path: expanded.first?.path,
                    timestamp: Date(),
                    status: .success
                ),
                at: 0
            )
            trimHistory()
            showBanner("已发送 \(report.filesSent) 个文件至 \(report.peerLabel)", isError: false)
            if notificationsEnabled {
                NotificationHelper.post(
                    title: "已发送至小米设备",
                    body: "\(title)（\(ByteCountFormatter.string(fromByteCount: Int64(report.totalBytes), countStyle: .file))）"
                )
            }
        case let .failure(error):
            transfers.insert(
                TransferItem(
                    direction: .outgoing,
                    title: title,
                    detail: "发送失败",
                    bytes: 0,
                    path: expanded.first?.path,
                    timestamp: Date(),
                    status: .failed(error.localizedDescription)
                ),
                at: 0
            )
            trimHistory()
            showBanner("发送失败: \(error.localizedDescription)", isError: true)
        }
        return result
    }

    public func openInboxFolder() {
        let url = URL(fileURLWithPath: inboxDir)
        if !FileManager.default.fileExists(atPath: url.path) {
            try? FileManager.default.createDirectory(at: url, withIntermediateDirectories: true)
        }
        NSWorkspace.shared.open(url)
    }

    public func showBanner(_ text: String, isError: Bool) {
        bannerMessage = text
        bannerIsError = isError
    }

    private func startQrCountdown(session: QrLoginSession) {
        qrCountdownTask?.cancel()
        qrCountdownTask = Task { [weak self] in
            var remaining = Int(session.timeoutSecs)
            while !Task.isCancelled && remaining > 0 {
                try? await Task.sleep(for: .seconds(1))
                if Task.isCancelled { return }
                remaining -= 1
                guard let self else { return }
                if case .waitingScan(let active, _) = self.qrState, active.lpUrl == session.lpUrl {
                    self.qrState = .waitingScan(session: active, remainingSeconds: max(0, remaining))
                } else {
                    return
                }
            }
        }
    }

    private func startPollingLoop() {
        pollTask?.cancel()
        pollTask = Task { [weak self] in
            while !Task.isCancelled {
                try? await Task.sleep(for: .milliseconds(500))
                if Task.isCancelled { return }
                guard let self, let activeService = self.service else { continue }

                let snapshot = await Task.detached {
                    (try? activeService.status(), (try? activeService.pollEvents()) ?? [])
                }.value

                if let status = snapshot.0 {
                    self.serviceStatus = status
                }
                for event in snapshot.1 {
                    self.handleNativeEvent(event)
                }

                self.peerPollCounter += 1
                if self.peerPollCounter >= 30 {
                    self.peerPollCounter = 0
                    if !self.isDiscovering {
                        self.refreshPeers(timeoutMs: 1200)
                    }
                }
            }
        }
    }

    private func handleNativeEvent(_ event: NativeEvent) {
        switch event {
        case let .fileReceived(_, path, filename, bytes, _):
            transfers.insert(
                TransferItem(
                    direction: .incoming,
                    title: filename,
                    detail: "已保存至接收目录",
                    bytes: bytes,
                    path: path,
                    timestamp: Date(),
                    status: .success
                ),
                at: 0
            )
            trimHistory()
            if notificationsEnabled {
                NotificationHelper.post(
                    title: "收到小米互传文件",
                    body: "\(filename)（\(ByteCountFormatter.string(fromByteCount: Int64(bytes), countStyle: .file))）"
                )
            }
        case let .fileReceiveFailed(streamId, error):
            transfers.insert(
                TransferItem(
                    direction: .incoming,
                    title: "流 #\(streamId)",
                    detail: "接收失败",
                    bytes: 0,
                    path: nil,
                    timestamp: Date(),
                    status: .failed(error)
                ),
                at: 0
            )
            trimHistory()
        case let .clipboardReceived(sourceDid, preview, charCount):
            clipboardLogs.insert(
                ClipboardLogItem(
                    direction: .incoming,
                    summary: "来自 \(sourceDid)（\(charCount) 字）",
                    detail: preview,
                    timestamp: Date()
                ),
                at: 0
            )
            trimHistory()
        case let .clipboardSent(sequence, channel):
            let currentText = NSPasteboard.general.string(forType: .string) ?? ""
            let preview = currentText.count > 80 ? String(currentText.prefix(80)) + "…" : currentText
            clipboardLogs.insert(
                ClipboardLogItem(
                    direction: .outgoing,
                    summary: "同步至手机（\(channel) #\(sequence)）",
                    detail: preview.isEmpty ? "已推送本地剪贴板更新" : preview,
                    timestamp: Date()
                ),
                at: 0
            )
            trimHistory()
        case .meshSynced, .peerConnected, .peerDisconnected, .serverStarted, .unknown:
            break
        }
    }

    private func trimHistory() {
        if transfers.count > 50 {
            transfers.removeLast(transfers.count - 50)
        }
        if clipboardLogs.count > 50 {
            clipboardLogs.removeLast(clipboardLogs.count - 50)
        }
    }
}
