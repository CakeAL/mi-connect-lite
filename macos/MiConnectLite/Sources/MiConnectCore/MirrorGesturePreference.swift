import Foundation

/// The menu-bar app and mirror helper share this preference within the same app bundle.
public enum MirrorGesturePreference {
    private static let key = "mcl.mirrorGestureTakeoverEnabled"
    public static let didChange = Notification.Name("com.cakeal.miconnectlite.mirrorGesturePreferenceChanged")

    public static var isEnabled: Bool {
        UserDefaults.standard.object(forKey: key) as? Bool ?? true
    }

    static func setEnabled(_ enabled: Bool) {
        UserDefaults.standard.set(enabled, forKey: key)
        DistributedNotificationCenter.default().postNotificationName(
            didChange, object: Bundle.main.bundleIdentifier, userInfo: nil, deliverImmediately: true
        )
    }
}

/// Cross-process notification emitted by `MiConnectMirror` when a phone file
/// share completes over the active mirror primary link.
public enum MirrorFileTransferNotice {
    public static let didReceive = Notification.Name("com.cakeal.miconnectlite.mirrorFileReceived")

    public static func post(filename: String, path: String, bytes: UInt64) {
        let userInfo: [String: Any] = [
            "filename": filename,
            "path": path,
            "bytes": NSNumber(value: bytes),
        ]
        DistributedNotificationCenter.default().postNotificationName(
            didReceive,
            object: Bundle.main.bundleIdentifier,
            userInfo: userInfo,
            deliverImmediately: true
        )
    }

    public static func parse(_ notification: Notification) -> (filename: String, path: String, bytes: UInt64)? {
        guard let info = notification.userInfo,
              let filename = info["filename"] as? String,
              let path = info["path"] as? String,
              let bytes = (info["bytes"] as? NSNumber)?.uint64Value
        else {
            return nil
        }
        return (filename, path, bytes)
    }
}
