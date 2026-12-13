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

    func checkAlerts(_ update: @escaping @MainActor @Sendable (String?) -> Void) {
        guard Bundle.main.bundleURL.pathExtension == "app" else { return }
        UNUserNotificationCenter.current().getNotificationSettings { settings in
            let denied = settings.authorizationStatus == .denied
            let disabled = settings.alertSetting == .disabled || settings.alertStyle == .none
            NSLog("Phone notifications: denied=%d alertsDisabled=%d", denied, disabled)
            let warning = denied ? "请在 Mac 系统设置中允许此应用发送通知" :
                (disabled ? "请在 Mac 通知设置中开启横幅或提醒" : nil)
            Task { @MainActor in update(warning) }
        }
    }

    func post(target: PhoneApplication, title: String, subtitle: String? = nil, body: String) {
        guard Bundle.main.bundleURL.pathExtension == "app",
              let route = try? JSONEncoder().encode(target) else { return }
        let content = UNMutableNotificationContent()
        content.title = title.isEmpty ? (target.name.isEmpty ? "手机通知" : target.name) : title
        if let subtitle, !subtitle.isEmpty {
            content.subtitle = subtitle
        }
        content.body = body
        content.sound = .default
        content.userInfo = ["phoneApplication": route]
        content.threadIdentifier = target.peerDid + "." + target.package
        UNUserNotificationCenter.current().add(
            UNNotificationRequest(identifier: UUID().uuidString, content: content, trigger: nil)
        ) { error in
            if let error {
                NSLog("Phone notification submission failed (%ld)", (error as NSError).code)
            } else {
                NSLog("Phone notification submitted to macOS")
            }
        }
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
