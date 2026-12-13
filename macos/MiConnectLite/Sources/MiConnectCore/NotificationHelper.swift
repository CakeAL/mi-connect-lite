import Foundation
import UserNotifications

public enum NotificationHelper {
    private static var isAppBundle: Bool {
        Bundle.main.bundleURL.pathExtension == "app"
    }

    public static func requestPermissionIfBundled() {
        guard isAppBundle else { return }
        UNUserNotificationCenter.current().requestAuthorization(options: [.alert, .sound]) { @Sendable _, _ in }
    }

    public static func post(title: String, body: String) {
        guard isAppBundle else { return }
        let content = UNMutableNotificationContent()
        content.title = title
        content.body = body
        content.sound = .default
        let request = UNNotificationRequest(
            identifier: UUID().uuidString,
            content: content,
            trigger: nil
        )
        UNUserNotificationCenter.current().add(request)
    }
}

@MainActor
final class PhoneNotificationDelegate: NSObject, UNUserNotificationCenterDelegate {
    private var open: ((PhoneApplication) -> Void)?

    func install(open: @escaping (PhoneApplication) -> Void) {
        self.open = open
        guard Bundle.main.bundleURL.pathExtension == "app" else { return }
        UNUserNotificationCenter.current().delegate = self
    }

    func post(target: PhoneApplication, title: String, body: String) {
        guard Bundle.main.bundleURL.pathExtension == "app",
              let route = try? JSONEncoder().encode(target) else { return }
        let content = UNMutableNotificationContent()
        content.title = title.isEmpty ? "手机通知" : title
        content.body = body
        content.sound = .default
        content.userInfo = ["phoneApplication": route]
        content.threadIdentifier = target.peerDid + "." + target.package
        UNUserNotificationCenter.current().add(
            UNNotificationRequest(identifier: UUID().uuidString, content: content, trigger: nil)
        )
    }

    nonisolated func userNotificationCenter(
        _ center: UNUserNotificationCenter, willPresent notification: UNNotification,
        withCompletionHandler completionHandler: @escaping (UNNotificationPresentationOptions) -> Void
    ) {
        completionHandler(notification.request.content.userInfo["phoneApplication"] != nil
            ? [.banner, .list, .sound] : [])
    }

    nonisolated func userNotificationCenter(
        _ center: UNUserNotificationCenter, didReceive response: UNNotificationResponse,
        withCompletionHandler completionHandler: @escaping () -> Void
    ) {
        defer { completionHandler() }
        guard response.actionIdentifier == UNNotificationDefaultActionIdentifier,
              let data = response.notification.request.content.userInfo["phoneApplication"] as? Data,
              let target = try? JSONDecoder().decode(PhoneApplication.self, from: data),
              !target.package.isEmpty else { return }
        Task { @MainActor [weak self] in self?.open?(target) }
    }
}
