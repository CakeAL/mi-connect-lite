import AppKit
import Foundation
import SwiftUI

/// User-selected notification presentation mode (matches `mc_core::file_notification::NotificationStyle`).
public enum NotificationStyle: String, CaseIterable, Codable, Sendable, Identifiable {
    case custom
    case system
    case off

    public var id: String { rawValue }

    public var label: String {
        switch self {
        case .custom: return "自绘通知"
        case .system: return "系统通知"
        case .off: return "关闭"
        }
    }

    public var summary: String {
        switch self {
        case .custom: return "AirDrop 风格悬浮卡片，支持实时传输速度与进度条，点击可定位文件或打开手机应用"
        case .system: return "使用 macOS 系统通知中心（不支持传输实时速度与进度条）"
        case .off: return "不弹出传输、更新或手机通知提醒"
        }
    }
}

public enum CustomNotificationAction: Equatable, Sendable {
    case revealFiles(paths: [String], fallbackDir: String)
    case openPhoneApp(PhoneApplication)
    case none
}

public enum CustomNotificationKind: Equatable, Sendable {
    case transferProgress(
        direction: String,
        filename: String,
        transferredBytes: UInt64,
        totalBytes: UInt64,
        bytesPerSec: UInt64
    )
    case completed(title: String, subtitle: String?, body: String, symbol: String, accent: CustomNoticeAccent)
}

public enum CustomNoticeAccent: Equatable, Sendable {
    case accent
    case green
    case orange
    case red
}

public struct CustomNotificationItem: Identifiable, Equatable, Sendable {
    public let id: String
    public var kind: CustomNotificationKind
    public var action: CustomNotificationAction
    public var updatedAt: Date

    public var isProgress: Bool {
        if case .transferProgress = kind { return true }
        return false
    }
}

/// Formats byte counts cleanly (`512 B`, `1.5 KB`, `12.4 MB`, `1.20 GB`).
public func formatCompactByteSize(_ bytes: UInt64) -> String {
    let kb: Double = 1024
    let mb: Double = kb * 1024
    let gb: Double = mb * 1024
    let v = Double(bytes)
    if v >= gb { return String(format: "%.2f GB", v / gb) }
    if v >= mb { return String(format: "%.1f MB", v / mb) }
    if v >= kb { return String(format: "%.1f KB", v / kb) }
    return "\(bytes) B"
}

private enum NoticeShadowInsets {
    static let top: CGFloat = 10
    static let horizontal: CGFloat = 18
    static let bottom: CGFloat = 20
    static let cardWidth: CGFloat = 336
}

@MainActor
public final class CustomNotificationCenter: ObservableObject {
    @Published public private(set) var items: [CustomNotificationItem] = []

    public var onRevealFiles: (([String], String) -> Void)?
    public var onOpenPhoneApp: ((PhoneApplication) -> Void)?

    private var panel: NSPanel?
    private var dismissTasks: [String: Task<Void, Never>] = [:]
    private var hoveredIds: Set<String> = []

    public init() {}

    public func upsertTransferProgress(
        transferId: String,
        direction: String,
        filename: String,
        transferredBytes: UInt64,
        totalBytes: UInt64,
        bytesPerSec: UInt64
    ) {
        dismissTasks[transferId]?.cancel()
        dismissTasks[transferId] = nil

        let item = CustomNotificationItem(
            id: transferId,
            kind: .transferProgress(
                direction: direction,
                filename: filename,
                transferredBytes: transferredBytes,
                totalBytes: totalBytes,
                bytesPerSec: bytesPerSec
            ),
            action: .none,
            updatedAt: Date()
        )
        upsert(item)

        // Safety auto-cleanup if a stream finishes or aborts without an explicit clear.
        let finished = totalBytes > 0 && transferredBytes >= totalBytes && bytesPerSec == 0
        scheduleDismiss(id: transferId, afterSeconds: finished ? 1.2 : 8.0)
    }

    public func clearTransferProgress(id: String) {
        dismiss(id: id)
    }

    public func clearTransfers(direction: String) {
        let matching = items.compactMap { item -> String? in
            if case let .transferProgress(dir, _, _, _, _) = item.kind, dir == direction {
                return item.id
            }
            return nil
        }
        for id in matching {
            dismiss(id: id)
        }
    }

    public func postFileReceived(_ notification: RustCore.FileReceiveNotification) {
        clearTransfers(direction: "receive")
        let item = CustomNotificationItem(
            id: notification.notificationId,
            kind: .completed(
                title: notification.title,
                subtitle: "点击在访达中定位选中文件",
                body: notification.body,
                symbol: "arrow.down.circle.fill",
                accent: .green
            ),
            action: .revealFiles(paths: notification.paths, fallbackDir: notification.fallbackDir),
            updatedAt: Date()
        )
        upsert(item)
        scheduleDismiss(id: item.id, afterSeconds: 5.5)
    }

    public func postPhoneNotification(
        target: PhoneApplication,
        title: String,
        subtitle: String?,
        body: String
    ) {
        let displayTitle = title.isEmpty ? (target.name.isEmpty ? "手机通知" : target.name) : title
        let id = "phone-\(target.peerDid)-\(target.package)-\(UUID().uuidString.prefix(8))"
        let item = CustomNotificationItem(
            id: id,
            kind: .completed(
                title: displayTitle,
                subtitle: subtitle,
                body: body,
                symbol: "bell.badge.fill",
                accent: .accent
            ),
            action: .openPhoneApp(target),
            updatedAt: Date()
        )
        upsert(item)
        scheduleDismiss(id: id, afterSeconds: 6.0)
    }

    public func postInfo(
        id: String = UUID().uuidString,
        title: String,
        subtitle: String? = nil,
        body: String,
        symbol: String = "checkmark.circle.fill",
        accent: CustomNoticeAccent = .accent,
        duration: Double = 4.5
    ) {
        let item = CustomNotificationItem(
            id: id,
            kind: .completed(
                title: title,
                subtitle: subtitle,
                body: body,
                symbol: symbol,
                accent: accent
            ),
            action: .none,
            updatedAt: Date()
        )
        upsert(item)
        scheduleDismiss(id: id, afterSeconds: duration)
    }

    public func handleTap(item: CustomNotificationItem) {
        switch item.action {
        case let .revealFiles(paths, fallbackDir):
            onRevealFiles?(paths, fallbackDir)
            dismiss(id: item.id)
        case let .openPhoneApp(target):
            onOpenPhoneApp?(target)
            dismiss(id: item.id)
        case .none:
            if !item.isProgress {
                dismiss(id: item.id)
            }
        }
    }

    public func setHovered(id: String, hovered: Bool) {
        if hovered {
            hoveredIds.insert(id)
            dismissTasks[id]?.cancel()
            dismissTasks[id] = nil
        } else {
            hoveredIds.remove(id)
            if let item = items.first(where: { $0.id == id }), !item.isProgress {
                scheduleDismiss(id: id, afterSeconds: 3.0)
            }
        }
    }

    public func dismiss(id: String) {
        dismissTasks[id]?.cancel()
        dismissTasks[id] = nil
        hoveredIds.remove(id)
        items.removeAll { $0.id == id }
        syncPanel()
    }

    public func dismissAll() {
        for task in dismissTasks.values {
            task.cancel()
        }
        dismissTasks.removeAll()
        hoveredIds.removeAll()
        items.removeAll()
        syncPanel()
    }

    private func upsert(_ item: CustomNotificationItem) {
        if let idx = items.firstIndex(where: { $0.id == item.id }) {
            items[idx] = item
        } else {
            items.insert(item, at: 0)
            if items.count > 4 {
                let removed = items.removeLast()
                dismissTasks[removed.id]?.cancel()
                dismissTasks[removed.id] = nil
            }
        }
        syncPanel()
    }

    private func scheduleDismiss(id: String, afterSeconds: Double) {
        dismissTasks[id]?.cancel()
        dismissTasks[id] = Task { @MainActor [weak self] in
            try? await Task.sleep(for: .seconds(afterSeconds))
            guard !Task.isCancelled, let self else { return }
            if self.hoveredIds.contains(id) { return }
            self.dismiss(id: id)
        }
    }

    private func syncPanel() {
        if items.isEmpty {
            panel?.orderOut(nil)
            panel?.contentView = nil
            panel = nil
            return
        }
        let targetPanel = ensurePanel()
        let contentHeight = CGFloat(items.count) * 102 + NoticeShadowInsets.top + NoticeShadowInsets.bottom
        let size = NSSize(
            width: NoticeShadowInsets.cardWidth + NoticeShadowInsets.horizontal * 2,
            height: max(124, contentHeight)
        )
        let screen = NSScreen.main ?? NSScreen.screens.first
        if let visible = screen?.visibleFrame {
            let origin = NSPoint(
                x: visible.maxX - size.width - 4,
                y: visible.maxY - size.height - 4
            )
            targetPanel.setFrame(NSRect(origin: origin, size: size), display: true)
            targetPanel.contentView?.frame = NSRect(origin: .zero, size: size)
        }
        targetPanel.orderFrontRegardless()
    }

    private func ensurePanel() -> NSPanel {
        if let existing = panel {
            return existing
        }
        let view = CustomNotificationStackView(center: self)
        let hosting = NSHostingView(rootView: view)
        hosting.wantsLayer = true
        hosting.layer?.backgroundColor = NSColor.clear.cgColor
        hosting.layer?.isOpaque = false

        let created = NSPanel(
            contentRect: NSRect(
                x: 0,
                y: 0,
                width: NoticeShadowInsets.cardWidth + NoticeShadowInsets.horizontal * 2,
                height: 140
            ),
            styleMask: [.borderless, .nonactivatingPanel],
            backing: .buffered,
            defer: false
        )
        created.isFloatingPanel = true
        created.level = .statusBar
        created.collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary, .transient]
        created.isOpaque = false
        created.backgroundColor = .clear
        created.hasShadow = false
        created.hidesOnDeactivate = false
        created.contentView = hosting
        panel = created
        return created
    }
}

private struct CustomNotificationStackView: View {
    @ObservedObject var center: CustomNotificationCenter

    var body: some View {
        VStack(alignment: .trailing, spacing: 10) {
            ForEach(center.items) { item in
                CustomNotificationCard(
                    item: item,
                    onTap: { center.handleTap(item: item) },
                    onDismiss: { center.dismiss(id: item.id) },
                    onHover: { hovered in center.setHovered(id: item.id, hovered: hovered) }
                )
            }
            Spacer(minLength: 0)
        }
        .padding(.top, NoticeShadowInsets.top)
        .padding(.horizontal, NoticeShadowInsets.horizontal)
        .padding(.bottom, NoticeShadowInsets.bottom)
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topTrailing)
    }
}

private struct CustomNotificationCard: View {
    let item: CustomNotificationItem
    let onTap: () -> Void
    let onDismiss: () -> Void
    let onHover: (Bool) -> Void

    var body: some View {
        Group {
            switch item.kind {
            case let .transferProgress(direction, filename, transferred, total, bytesPerSec):
                transferBody(
                    direction: direction,
                    filename: filename,
                    transferred: transferred,
                    total: total,
                    bytesPerSec: bytesPerSec
                )
            case let .completed(title, subtitle, body, symbol, accent):
                completedBody(
                    title: title,
                    subtitle: subtitle,
                    body: body,
                    symbol: symbol,
                    accent: accent
                )
            }
        }
        .padding(12)
        .frame(width: NoticeShadowInsets.cardWidth, alignment: .leading)
        .miGlassPanel(cornerRadius: 16)
        .clipShape(RoundedRectangle(cornerRadius: 16, style: .continuous))
        .shadow(color: .black.opacity(0.20), radius: 12, x: 0, y: 5)
        .contentShape(RoundedRectangle(cornerRadius: 16, style: .continuous))
        .onTapGesture(perform: onTap)
        .onHover(perform: onHover)
    }

    private func transferBody(
        direction: String,
        filename: String,
        transferred: UInt64,
        total: UInt64,
        bytesPerSec: UInt64
    ) -> some View {
        let isReceive = direction == "receive"
        let fraction = total > 0 ? min(1.0, Double(transferred) / Double(total)) : 0
        let percent = Int((fraction * 100).rounded())
        let speedText = bytesPerSec > 0 ? "\(formatCompactByteSize(bytesPerSec))/s" : "计算中…"
        let sizeText = total > 0
            ? "\(formatCompactByteSize(min(transferred, total))) / \(formatCompactByteSize(total))"
            : formatCompactByteSize(transferred)

        return VStack(alignment: .leading, spacing: 7) {
            HStack(spacing: 8) {
                Image(systemName: isReceive ? "arrow.down.circle.fill" : "arrow.up.circle.fill")
                    .font(.system(size: 18))
                    .foregroundStyle(Color.accentColor)
                VStack(alignment: .leading, spacing: 1) {
                    Text(isReceive ? "正在接收文件" : "正在发送文件")
                        .font(.system(size: 12, weight: .semibold))
                    Text(filename)
                        .font(.system(size: 11))
                        .foregroundStyle(.secondary)
                        .lineLimit(1)
                        .truncationMode(.middle)
                }
                Spacer(minLength: 4)
                Text(speedText)
                    .font(.system(size: 11, weight: .semibold, design: .monospaced))
                    .padding(.horizontal, 7)
                    .padding(.vertical, 2)
                    .background(Color.accentColor.opacity(0.14), in: Capsule())
                    .foregroundStyle(Color.accentColor)
                Button(action: onDismiss) {
                    Image(systemName: "xmark")
                        .font(.system(size: 10, weight: .semibold))
                        .foregroundStyle(.secondary)
                }
                .buttonStyle(.plain)
            }

            ProgressView(value: fraction)
                .progressViewStyle(.linear)
                .tint(Color.accentColor)

            HStack {
                Text(sizeText)
                    .font(.system(size: 10.5))
                    .foregroundStyle(.secondary)
                Spacer()
                if total > 0 {
                    Text("\(percent)%")
                        .font(.system(size: 10.5, weight: .medium, design: .monospaced))
                        .foregroundStyle(.secondary)
                }
            }
        }
    }

    private func completedBody(
        title: String,
        subtitle: String?,
        body: String,
        symbol: String,
        accent: CustomNoticeAccent
    ) -> some View {
        let color: Color = switch accent {
        case .accent: .accentColor
        case .green: .green
        case .orange: .orange
        case .red: .red
        }

        return HStack(alignment: .top, spacing: 10) {
            Image(systemName: symbol)
                .font(.system(size: 19))
                .foregroundStyle(color)
                .padding(.top, 1)

            VStack(alignment: .leading, spacing: 2) {
                HStack(alignment: .center, spacing: 6) {
                    Text(title)
                        .font(.system(size: 12.5, weight: .semibold))
                        .lineLimit(1)
                    Spacer(minLength: 4)
                    Button(action: onDismiss) {
                        Image(systemName: "xmark")
                            .font(.system(size: 10, weight: .semibold))
                            .foregroundStyle(.secondary)
                    }
                    .buttonStyle(.plain)
                }
                if let subtitle, !subtitle.isEmpty {
                    Text(subtitle)
                        .font(.system(size: 10.5, weight: .medium))
                        .foregroundStyle(color)
                        .lineLimit(1)
                }
                if !body.isEmpty {
                    Text(body)
                        .font(.system(size: 11.5))
                        .foregroundStyle(.secondary)
                        .lineLimit(2)
                        .fixedSize(horizontal: false, vertical: true)
                }
            }
        }
    }
}
