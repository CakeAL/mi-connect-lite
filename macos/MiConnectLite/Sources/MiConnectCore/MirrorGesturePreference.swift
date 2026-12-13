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
