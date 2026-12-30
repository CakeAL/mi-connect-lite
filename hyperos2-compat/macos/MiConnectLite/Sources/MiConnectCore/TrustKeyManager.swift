import CryptoKit
import Foundation
import LocalAuthentication
import Security

public enum TrustAuthFailure: Error, Sendable, Equatable {
    case biometryUnavailable(String)
    case biometryChanged
    case cancelled
    case missingPrivateKey
    case invalidPayload
    case signingFailed(String)

    public var wireErrorCode: Int32 {
        switch self {
        case .cancelled:
            return 2
        case .biometryChanged:
            return 3
        case .biometryUnavailable, .missingPrivateKey, .invalidPayload, .signingFailed:
            return 1
        }
    }
}

public struct TrustCapability: Sendable, Equatable {
    public let touchIdAvailable: Bool
    public let hasStoredKey: Bool
    public let publicKeyPKCS1Hex: String?
}

/// Manages `MiConnectLite`'s standalone RSA-2048 biometric trust keypair (`~/.config/mcl/trust_rsa.key`)
/// and on-demand `LocalAuthentication` Touch ID verification without accessing any vendor Keychain items.
public struct TrustKeyStore: Sendable {
    public let directoryURL: URL

    public static let `default` = TrustKeyStore(
        directoryURL: FileManager.default.homeDirectoryForCurrentUser
            .appendingPathComponent(".config", isDirectory: true)
            .appendingPathComponent("mcl", isDirectory: true)
    )

    public init(directoryURL: URL) {
        self.directoryURL = directoryURL
    }

    public var privateKeyURL: URL {
        directoryURL.appendingPathComponent("trust_rsa.key", isDirectory: false)
    }

    public var domainStateURL: URL {
        directoryURL.appendingPathComponent("trust_domain_state.bin", isDirectory: false)
    }

    public static func isTouchIDAvailable() -> Bool {
        let context = LAContext()
        var error: NSError?
        return context.canEvaluatePolicy(.deviceOwnerAuthenticationWithBiometrics, error: &error)
    }

    public static func currentBiometryDomainStateDigest() -> Data? {
        let context = LAContext()
        var error: NSError?
        guard context.canEvaluatePolicy(.deviceOwnerAuthenticationWithBiometrics, error: &error),
              let state = context.evaluatedPolicyDomainState
        else {
            return nil
        }
        return Data(SHA256.hash(data: state))
    }

    public func currentCapability() -> TrustCapability {
        let available = Self.isTouchIDAvailable()
        let pubHex = currentPublicKeyPKCS1Hex(checkDomainState: available)
        return TrustCapability(
            touchIdAvailable: available,
            hasStoredKey: pubHex != nil,
            publicKeyPKCS1Hex: pubHex
        )
    }

    public func currentPublicKeyPKCS1Hex(checkDomainState: Bool = true) -> String? {
        if checkDomainState, hasBiometryDomainChanged() {
            resetKey()
            return nil
        }
        guard let privKey = try? loadPrivateKey(),
              let pubKey = SecKeyCopyPublicKey(privKey),
              let pubData = exportKeyData(pubKey),
              pubData.count == 270
        else {
            return nil
        }
        return Self.hexLower(pubData)
    }

    public func ensureKeyPairAndExportPublicKeyHex() throws -> String {
        if hasBiometryDomainChanged() {
            resetKey()
        }
        if let existing = currentPublicKeyPKCS1Hex(checkDomainState: false) {
            return existing
        }

        let attrs: [String: Any] = [
            kSecAttrKeyType as String: kSecAttrKeyTypeRSA,
            kSecAttrKeySizeInBits as String: 2048,
            kSecPrivateKeyAttrs as String: [
                kSecAttrIsPermanent as String: false,
            ],
        ]
        var cfErr: Unmanaged<CFError>?
        guard let privateKey = SecKeyCreateRandomKey(attrs as CFDictionary, &cfErr) else {
            let msg = cfErr?.takeRetainedValue().localizedDescription ?? "SecKeyCreateRandomKey failed"
            throw TrustAuthFailure.signingFailed(msg)
        }
        guard let privData = exportKeyData(privateKey),
              let pubKey = SecKeyCopyPublicKey(privateKey),
              let pubData = exportKeyData(pubKey),
              pubData.count == 270
        else {
            throw TrustAuthFailure.signingFailed("failed to export RSA-2048 PKCS#1 key material")
        }

        try FileManager.default.createDirectory(at: directoryURL, withIntermediateDirectories: true)
        try FileManager.default.setAttributes([.posixPermissions: 0o700], ofItemAtPath: directoryURL.path)
        try privData.write(to: privateKeyURL, options: .atomic)
        try FileManager.default.setAttributes([.posixPermissions: 0o600], ofItemAtPath: privateKeyURL.path)

        if let digest = Self.currentBiometryDomainStateDigest() {
            try? digest.write(to: domainStateURL, options: .atomic)
            try? FileManager.default.setAttributes([.posixPermissions: 0o600], ofItemAtPath: domainStateURL.path)
        }
        return Self.hexLower(pubData)
    }

    public func signPKCS1SHA256WithoutPrompt(payloadData: Data) throws -> Data {
        guard let privateKey = try? loadPrivateKey() else {
            throw TrustAuthFailure.missingPrivateKey
        }
        var cfErr: Unmanaged<CFError>?
        guard let signature = SecKeyCreateSignature(
            privateKey,
            .rsaSignatureMessagePKCS1v15SHA256,
            payloadData as CFData,
            &cfErr
        ) as Data? else {
            let msg = cfErr?.takeRetainedValue().localizedDescription ?? "SecKeyCreateSignature failed"
            throw TrustAuthFailure.signingFailed(msg)
        }
        return signature
    }

    public func authenticateAndSign(
        payloadHex: String,
        reason: String
    ) async -> Result<String, TrustAuthFailure> {
        guard let payloadData = Self.dataFromHex(payloadHex), !payloadData.isEmpty else {
            return .failure(.invalidPayload)
        }
        if hasBiometryDomainChanged() {
            resetKey()
            return .failure(.biometryChanged)
        }
        guard FileManager.default.fileExists(atPath: privateKeyURL.path) else {
            return .failure(.missingPrivateKey)
        }

        let context = LAContext()
        context.touchIDAuthenticationAllowableReuseDuration = 3
        let policy: LAPolicy = .deviceOwnerAuthentication
        var evalErr: NSError?
        guard context.canEvaluatePolicy(policy, error: &evalErr) else {
            return .failure(.biometryUnavailable(evalErr?.localizedDescription ?? "Device authentication unavailable"))
        }

        let authenticated: Result<Void, TrustAuthFailure> = await withCheckedContinuation { continuation in
            context.evaluatePolicy(policy, localizedReason: reason) { ok, err in
                if ok {
                    continuation.resume(returning: .success(()))
                } else if let laErr = err as? LAError,
                          laErr.code == .userCancel || laErr.code == .appCancel || laErr.code == .systemCancel || laErr.code == .userFallback
                {
                    continuation.resume(returning: .failure(.cancelled))
                } else {
                    continuation.resume(returning: .failure(.signingFailed(err?.localizedDescription ?? "Authentication failed")))
                }
            }
        }
        context.invalidate()

        switch authenticated {
        case .success:
            do {
                let sig = try signPKCS1SHA256WithoutPrompt(payloadData: payloadData)
                return .success(Self.hexLower(sig))
            } catch let fail as TrustAuthFailure {
                return .failure(fail)
            } catch {
                return .failure(.signingFailed(error.localizedDescription))
            }
        case let .failure(err):
            return .failure(err)
        }
    }

    public func resetKey() {
        try? FileManager.default.removeItem(at: privateKeyURL)
        try? FileManager.default.removeItem(at: domainStateURL)
    }

    private func hasBiometryDomainChanged() -> Bool {
        guard let stored = try? Data(contentsOf: domainStateURL),
              let current = Self.currentBiometryDomainStateDigest()
        else {
            return false
        }
        return stored != current
    }

    private func loadPrivateKey() throws -> SecKey {
        let privData = try Data(contentsOf: privateKeyURL)
        let attrs: [String: Any] = [
            kSecAttrKeyType as String: kSecAttrKeyTypeRSA,
            kSecAttrKeyClass as String: kSecAttrKeyClassPrivate,
            kSecAttrKeySizeInBits as String: 2048,
        ]
        var cfErr: Unmanaged<CFError>?
        guard let key = SecKeyCreateWithData(privData as CFData, attrs as CFDictionary, &cfErr) else {
            throw TrustAuthFailure.missingPrivateKey
        }
        return key
    }

    private func exportKeyData(_ key: SecKey) -> Data? {
        var cfErr: Unmanaged<CFError>?
        return SecKeyCopyExternalRepresentation(key, &cfErr) as Data?
    }

    public static func hexLower(_ data: Data) -> String {
        data.map { String(format: "%02x", $0) }.joined()
    }

    public static func dataFromHex(_ hex: String) -> Data? {
        let clean = hex.trimmingCharacters(in: .whitespacesAndNewlines)
        guard clean.count % 2 == 0 else { return nil }
        var out = Data(capacity: clean.count / 2)
        var idx = clean.startIndex
        while idx < clean.endIndex {
            let next = clean.index(idx, offsetBy: 2)
            guard let byte = UInt8(clean[idx..<next], radix: 16) else { return nil }
            out.append(byte)
            idx = next
        }
        return out
    }
}
