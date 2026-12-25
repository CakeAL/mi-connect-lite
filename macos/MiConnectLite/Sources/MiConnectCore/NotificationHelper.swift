import AppKit
import Foundation
import UserNotifications

public enum NotificationRevealTarget: Equatable, Sendable {
    case selectFiles([URL])
    case openFolder(URL)
}

public enum NotificationHelper {
    private static let fileReceiveThreadId = "mcl.file-receive"
    static let fileReceivePathsKey = "fileReceivePaths"
    static let fileReceiveFallbackDirKey = "fileReceiveFallbackDir"
    static let fileReceiveSilentKey = "fileReceiveSilent"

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

    public static func postFileReceived(_ notification: RustCore.FileReceiveNotification) {
        guard isAppBundle else { return }
        let content = UNMutableNotificationContent()
        content.title = notification.title
        content.body = notification.body
        content.sound = notification.isUpdate ? nil : .default
        content.threadIdentifier = fileReceiveThreadId
        content.userInfo = [
            fileReceivePathsKey: notification.paths,
            fileReceiveFallbackDirKey: notification.fallbackDir,
            fileReceiveSilentKey: notification.isUpdate,
        ]
        let request = UNNotificationRequest(
            identifier: notification.notificationId,
            content: content,
            trigger: nil
        )
        UNUserNotificationCenter.current().add(request)
    }

    public static func resolveRevealTarget(
        paths: [String],
        fallbackDir: String,
        defaultInboxDir: String,
        fileExists: (String) -> Bool = { FileManager.default.fileExists(atPath: $0) }
    ) -> NotificationRevealTarget? {
        let existing = paths
            .map { $0.trimmingCharacters(in: .whitespacesAndNewlines) }
            .filter { !$0.isEmpty && fileExists($0) }
            .map { URL(fileURLWithPath: $0) }
        if !existing.isEmpty {
            return .selectFiles(existing)
        }
        let trimmedFallback = fallbackDir.trimmingCharacters(in: .whitespacesAndNewlines)
        if !trimmedFallback.isEmpty, fileExists(trimmedFallback) {
            return .openFolder(URL(fileURLWithPath: trimmedFallback))
        }
        let trimmedInbox = defaultInboxDir.trimmingCharacters(in: .whitespacesAndNewlines)
        if !trimmedInbox.isEmpty {
            return .openFolder(URL(fileURLWithPath: trimmedInbox))
        }
        return nil
    }
}

@MainActor
final class PhoneNotificationDelegate: NSObject, UNUserNotificationCenterDelegate {
    private var open: ((PhoneApplication) -> Void)?
    private var revealFiles: (([String], String) -> Void)?

    func install(
        open: @escaping (PhoneApplication) -> Void,
        revealFiles: @escaping ([String], String) -> Void
    ) {
        self.open = open
        self.revealFiles = revealFiles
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
        let userInfo = notification.request.content.userInfo
        if userInfo["phoneApplication"] != nil {
            completionHandler([.banner, .list, .sound])
        } else if userInfo[NotificationHelper.fileReceivePathsKey] != nil {
            let silent = userInfo[NotificationHelper.fileReceiveSilentKey] as? Bool ?? false
            completionHandler(silent ? [.banner, .list] : [.banner, .list, .sound])
        } else {
            completionHandler([])
        }
    }

    nonisolated func userNotificationCenter(
        _ center: UNUserNotificationCenter, didReceive response: UNNotificationResponse,
        withCompletionHandler completionHandler: @escaping () -> Void
    ) {
        defer { completionHandler() }
        guard response.actionIdentifier == UNNotificationDefaultActionIdentifier else { return }
        let userInfo = response.notification.request.content.userInfo
        if let data = userInfo["phoneApplication"] as? Data,
           let target = try? JSONDecoder().decode(PhoneApplication.self, from: data),
           !target.package.isEmpty {
            Task { @MainActor [weak self] in self?.open?(target) }
            return
        }
        if let paths = userInfo[NotificationHelper.fileReceivePathsKey] as? [String] {
            let fallbackDir = userInfo[NotificationHelper.fileReceiveFallbackDirKey] as? String ?? ""
            Task { @MainActor [weak self] in self?.revealFiles?(paths, fallbackDir) }
        }
    }
}
