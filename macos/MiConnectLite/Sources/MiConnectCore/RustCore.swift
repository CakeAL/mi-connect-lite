import CMiConnectFFI
import Foundation

public enum RustCoreError: LocalizedError, Sendable {
    case nullPointer
    case invalidUtf8
    case decodeFailed(String)
    case remote(String)

    public var errorDescription: String? {
        switch self {
        case .nullPointer:
            return "Rust FFI 返回了空指针"
        case .invalidUtf8:
            return "Rust FFI 返回了无效的 UTF-8 数据"
        case let .decodeFailed(reason):
            return "解析 Rust FFI 响应失败: \(reason)"
        case let .remote(message):
            return message
        }
    }
}

private struct Envelope<T: Decodable>: Decodable {
    let ok: T?
    let error: String?
}

public struct AccountStatus: Codable, Sendable, Equatable {
    public let loggedIn: Bool
    public let source: String
    public let userIdMasked: String?
    public let uidHashHex: String
    public let certEnrolled: Bool
    public let didShort: String?
    public let didLong: String?
    public let accountPath: String
    public let certPath: String

    enum CodingKeys: String, CodingKey {
        case loggedIn = "logged_in"
        case source
        case userIdMasked = "user_id_masked"
        case uidHashHex = "uid_hash_hex"
        case certEnrolled = "cert_enrolled"
        case didShort = "did_short"
        case didLong = "did_long"
        case accountPath = "account_path"
        case certPath = "cert_path"
    }
}

public struct QrLoginSession: Codable, Sendable, Equatable {
    public let loginUrl: String
    public let qrImageUrl: String
    public let lpUrl: String
    public let qrTips: String
    public let timeoutSecs: UInt64

    enum CodingKeys: String, CodingKey {
        case loginUrl = "login_url"
        case qrImageUrl = "qr_image_url"
        case lpUrl = "lp_url"
        case qrTips = "qr_tips"
        case timeoutSecs = "timeout_secs"
    }
}

public struct DiscoveredPeer: Codable, Sendable, Equatable, Identifiable {
    public let did: String
    public let name: String
    public let ip: String
    public let port: UInt16
    public let uidHashHex: String
    public let sameAccount: Bool

    public var id: String { "\(did)-\(ip)-\(port)" }
    public var socketAddress: String { "\(ip):\(port)" }

    enum CodingKeys: String, CodingKey {
        case did
        case name
        case ip
        case port
        case uidHashHex = "uid_hash_hex"
        case sameAccount = "same_account"
    }
}

public struct SendFilesRequest: Codable, Sendable {
    public let target: String?
    public let deviceName: String
    public let files: [String]
    public let timeoutSecs: UInt64
    public let useAccount: Bool

    public init(
        target: String?,
        deviceName: String,
        files: [String],
        timeoutSecs: UInt64 = 120,
        useAccount: Bool = true
    ) {
        self.target = target
        self.deviceName = deviceName
        self.files = files
        self.timeoutSecs = timeoutSecs
        self.useAccount = useAccount
    }

    enum CodingKeys: String, CodingKey {
        case target
        case deviceName = "device_name"
        case files
        case timeoutSecs = "timeout_secs"
        case useAccount = "use_account"
    }
}

public struct SendReport: Codable, Sendable, Equatable {
    public let taskId: String
    public let filesSent: Int
    public let totalBytes: UInt64
    public let peerAddr: String
    public let peerLabel: String

    enum CodingKeys: String, CodingKey {
        case taskId = "task_id"
        case filesSent = "files_sent"
        case totalBytes = "total_bytes"
        case peerAddr = "peer_addr"
        case peerLabel = "peer_label"
    }
}

public struct ServiceConfig: Codable, Sendable, Equatable {
    public let deviceName: String
    public let inboxDir: String
    public let autoAccept: Bool
    public let clipboardEnabled: Bool
    public let externalClipboard: Bool
    public let useAccount: Bool
    public let port: UInt16

    public init(
        deviceName: String,
        inboxDir: String,
        autoAccept: Bool = true,
        clipboardEnabled: Bool = true,
        externalClipboard: Bool = true,
        useAccount: Bool = true,
        port: UInt16 = 0
    ) {
        self.deviceName = deviceName
        self.inboxDir = inboxDir
        self.autoAccept = autoAccept
        self.clipboardEnabled = clipboardEnabled
        self.externalClipboard = externalClipboard
        self.useAccount = useAccount
        self.port = port
    }

    enum CodingKeys: String, CodingKey {
        case deviceName = "device_name"
        case inboxDir = "inbox_dir"
        case autoAccept = "auto_accept"
        case clipboardEnabled = "clipboard_enabled"
        case externalClipboard = "external_clipboard"
        case useAccount = "use_account"
        case port
    }
}

public struct ServiceStatus: Codable, Sendable, Equatable {
    public let running: Bool
    public let listenPort: UInt16
    public let didShort: String
    public let uidHashHex: String
    public let peerDid: String?
    public let peerConnected: Bool
    public let meshSynced: Bool
    public let receivedCount: UInt64
    public let clipboardActive: Bool
    public let clipboardPeerAddr: String?
    public let lastError: String?

    enum CodingKeys: String, CodingKey {
        case running
        case listenPort = "listen_port"
        case didShort = "did_short"
        case uidHashHex = "uid_hash_hex"
        case peerDid = "peer_did"
        case peerConnected = "peer_connected"
        case meshSynced = "mesh_synced"
        case receivedCount = "received_count"
        case clipboardActive = "clipboard_active"
        case clipboardPeerAddr = "clipboard_peer_addr"
        case lastError = "last_error"
    }
}

public enum NativeEvent: Decodable, Sendable, Equatable {
    case serverStarted(port: UInt16, did: String, accountHash: String)
    case peerConnected(peerDid: String, peerAddr: String, sameAccount: Bool)
    case peerDisconnected(peerDid: String)
    case meshSynced(peerDid: String)
    case fileReceived(streamId: Int32, path: String, filename: String, bytes: UInt64, sha256Hex: String)
    case fileReceiveFailed(streamId: Int32, error: String)
    case clipboardReceived(sourceDid: String, preview: String, charCount: Int, text: String)
    case clipboardSent(sequence: UInt64, channel: String)
    case unknown(kind: String)

    enum CodingKeys: String, CodingKey {
        case kind
        case port
        case did
        case accountHash = "account_hash"
        case peerDid = "peer_did"
        case peerAddr = "peer_addr"
        case sameAccount = "same_account"
        case streamId = "stream_id"
        case path
        case filename
        case bytes
        case sha256Hex = "sha256_hex"
        case error
        case sourceDid = "source_did"
        case preview
        case charCount = "char_count"
        case text
        case sequence
        case channel
    }

    public init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        let kind = try container.decode(String.self, forKey: .kind)
        switch kind {
        case "server_started":
            self = .serverStarted(
                port: try container.decode(UInt16.self, forKey: .port),
                did: try container.decode(String.self, forKey: .did),
                accountHash: try container.decode(String.self, forKey: .accountHash)
            )
        case "peer_connected":
            self = .peerConnected(
                peerDid: try container.decode(String.self, forKey: .peerDid),
                peerAddr: try container.decode(String.self, forKey: .peerAddr),
                sameAccount: try container.decode(Bool.self, forKey: .sameAccount)
            )
        case "peer_disconnected":
            self = .peerDisconnected(peerDid: try container.decode(String.self, forKey: .peerDid))
        case "mesh_synced":
            self = .meshSynced(peerDid: try container.decode(String.self, forKey: .peerDid))
        case "file_received":
            self = .fileReceived(
                streamId: try container.decode(Int32.self, forKey: .streamId),
                path: try container.decode(String.self, forKey: .path),
                filename: try container.decode(String.self, forKey: .filename),
                bytes: try container.decode(UInt64.self, forKey: .bytes),
                sha256Hex: try container.decode(String.self, forKey: .sha256Hex)
            )
        case "file_receive_failed":
            self = .fileReceiveFailed(
                streamId: try container.decode(Int32.self, forKey: .streamId),
                error: try container.decode(String.self, forKey: .error)
            )
        case "clipboard_received":
            let preview = try container.decode(String.self, forKey: .preview)
            let text = try container.decodeIfPresent(String.self, forKey: .text) ?? preview
            self = .clipboardReceived(
                sourceDid: try container.decode(String.self, forKey: .sourceDid),
                preview: preview,
                charCount: try container.decode(Int.self, forKey: .charCount),
                text: text
            )
        case "clipboard_sent":
            self = .clipboardSent(
                sequence: try container.decode(UInt64.self, forKey: .sequence),
                channel: try container.decode(String.self, forKey: .channel)
            )
        default:
            self = .unknown(kind: kind)
        }
    }
}

public enum RustCore {
    public static func accountStatus() throws -> AccountStatus {
        try decodeResult(mc_account_status(), as: AccountStatus.self)
    }

    public static func startQrLogin() throws -> QrLoginSession {
        try decodeResult(mc_qr_login_start(), as: QrLoginSession.self)
    }

    public static func pollQrLogin(session: QrLoginSession, autoEnroll: Bool = true) throws -> AccountStatus {
        let data = try JSONEncoder().encode(session)
        guard let json = String(data: data, encoding: .utf8) else {
            throw RustCoreError.invalidUtf8
        }
        return try json.withCString { cStr in
            try decodeResult(mc_qr_login_poll(cStr, autoEnroll), as: AccountStatus.self)
        }
    }

    public static func enrollCert(force: Bool = false) throws -> AccountStatus {
        try decodeResult(mc_cert_enroll(force), as: AccountStatus.self)
    }

    public static func logout(removeCert: Bool = true) throws -> AccountStatus {
        try decodeResult(mc_account_logout(removeCert), as: AccountStatus.self)
    }

    public static func discoverPeers(timeoutMs: UInt32 = 2200) throws -> [DiscoveredPeer] {
        try decodeResult(mc_discover_peers(timeoutMs), as: [DiscoveredPeer].self)
    }

    public static func sendFiles(_ request: SendFilesRequest) throws -> SendReport {
        let data = try JSONEncoder().encode(request)
        guard let json = String(data: data, encoding: .utf8) else {
            throw RustCoreError.invalidUtf8
        }
        return try json.withCString { cStr in
            try decodeResult(mc_send_files(cStr), as: SendReport.self)
        }
    }

    fileprivate static func decodeResult<T: Decodable>(
        _ ptr: UnsafeMutablePointer<CChar>?,
        as type: T.Type
    ) throws -> T {
        guard let ptr else {
            throw RustCoreError.nullPointer
        }
        defer { mc_string_free(ptr) }
        let jsonString = String(cString: ptr)
        guard let data = jsonString.data(using: .utf8) else {
            throw RustCoreError.invalidUtf8
        }
        let envelope: Envelope<T>
        do {
            envelope = try JSONDecoder().decode(Envelope<T>.self, from: data)
        } catch {
            throw RustCoreError.decodeFailed("\(error.localizedDescription) [raw=\(jsonString)]")
        }
        if let err = envelope.error {
            throw RustCoreError.remote(err)
        }
        guard let value = envelope.ok else {
            throw RustCoreError.decodeFailed("missing `ok` payload")
        }
        return value
    }

    fileprivate static func decodeErrorEnvelope(_ ptr: UnsafeMutablePointer<CChar>?) -> String? {
        guard let ptr else { return nil }
        defer { mc_string_free(ptr) }
        let jsonString = String(cString: ptr)
        guard let data = jsonString.data(using: .utf8),
              let envelope = try? JSONDecoder().decode(Envelope<String>.self, from: data)
        else {
            return jsonString
        }
        return envelope.error ?? jsonString
    }
}

public final class ManagedNativeService: @unchecked Sendable {
    private let lock = NSLock()
    private var handle: OpaquePointer?

    public init(config: ServiceConfig) throws {
        let data = try JSONEncoder().encode(config)
        guard let json = String(data: data, encoding: .utf8) else {
            throw RustCoreError.invalidUtf8
        }
        var errPtr: UnsafeMutablePointer<CChar>?
        let created = json.withCString { cStr in
            mc_service_start(cStr, &errPtr)
        }
        if let errMsg = RustCore.decodeErrorEnvelope(errPtr) {
            throw RustCoreError.remote(errMsg)
        }
        guard let created else {
            throw RustCoreError.nullPointer
        }
        self.handle = created
    }

    deinit {
        stop()
    }

    public func status() throws -> ServiceStatus {
        let ptr = lock.withLock { handle }
        guard let ptr else {
            throw RustCoreError.remote("后台服务已停止")
        }
        return try RustCore.decodeResult(mc_service_status(ptr), as: ServiceStatus.self)
    }

    public func pollEvents() throws -> [NativeEvent] {
        let ptr = lock.withLock { handle }
        guard let ptr else {
            return []
        }
        return try RustCore.decodeResult(mc_service_poll_events(ptr), as: [NativeEvent].self)
    }

    public func connectClipboard(peerAddress: String) throws -> ServiceStatus {
        let ptr = lock.withLock { handle }
        guard let ptr else {
            throw RustCoreError.remote("后台服务未运行")
        }
        return try peerAddress.withCString { cStr in
            try RustCore.decodeResult(mc_service_connect_clipboard(ptr, cStr), as: ServiceStatus.self)
        }
    }

    public func disconnectClipboard() throws -> ServiceStatus {
        let ptr = lock.withLock { handle }
        guard let ptr else {
            throw RustCoreError.remote("后台服务未运行")
        }
        return try RustCore.decodeResult(mc_service_disconnect_clipboard(ptr), as: ServiceStatus.self)
    }

    public func pushClipboardText(_ text: String) throws {
        let ptr = lock.withLock { handle }
        guard let ptr else {
            throw RustCoreError.remote("后台服务未运行")
        }
        _ = try text.withCString { cStr in
            try RustCore.decodeResult(mc_service_push_clipboard_text(ptr, cStr), as: Bool.self)
        }
    }

    public func stop() {
        let taken: OpaquePointer? = lock.withLock {
            let current = handle
            handle = nil
            return current
        }
        if let taken {
            mc_service_stop(taken)
        }
    }
}

/// Expands dropped file/directory URLs into concrete regular files suitable for sending.
public func expandDroppedFileURLs(_ urls: [URL], maxFiles: Int = 200) -> [URL] {
    let fm = FileManager.default
    var seen = Set<String>()
    var results: [URL] = []

    func appendFile(_ url: URL) {
        guard results.count < maxFiles else { return }
        let standardized = url.standardizedFileURL
        let path = standardized.path
        guard !path.isEmpty,
              standardized.lastPathComponent != ".DS_Store",
              !seen.contains(path)
        else { return }

        var isDir: ObjCBool = false
        guard fm.fileExists(atPath: path, isDirectory: &isDir) else { return }
        if !isDir.boolValue {
            seen.insert(path)
            results.append(standardized)
        } else if let enumerator = fm.enumerator(
            at: standardized,
            includingPropertiesForKeys: [.isRegularFileKey, .isHiddenKey],
            options: [.skipsHiddenFiles, .skipsPackageDescendants]
        ) {
            for case let child as URL in enumerator {
                if results.count >= maxFiles { break }
                let values = try? child.resourceValues(forKeys: [.isRegularFileKey, .isHiddenKey])
                if values?.isRegularFile == true && values?.isHidden != true {
                    let childPath = child.standardizedFileURL.path
                    if child.lastPathComponent != ".DS_Store" && !seen.contains(childPath) {
                        seen.insert(childPath)
                        results.append(child.standardizedFileURL)
                    }
                }
            }
        }
    }

    for url in urls where url.isFileURL {
        appendFile(url)
    }
    return results
}
