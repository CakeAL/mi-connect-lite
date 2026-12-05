import AppKit
import SwiftUI

/// AppKit NSViewRepresentable drop receiver so `.nonactivatingPanel` handles
/// Finder / Desktop file drops reliably without stealing focus.
public struct FileDropTargetView: NSViewRepresentable {
    @Binding public var isTargeted: Bool
    public let onDropFiles: ([URL]) -> Void

    public init(isTargeted: Binding<Bool>, onDropFiles: @escaping ([URL]) -> Void) {
        self._isTargeted = isTargeted
        self.onDropFiles = onDropFiles
    }

    public func makeNSView(context: Context) -> DropReceiverNSView {
        let view = DropReceiverNSView()
        view.onHoverChange = { hovered in
            DispatchQueue.main.async {
                self.isTargeted = hovered
            }
        }
        view.onDropFiles = onDropFiles
        return view
    }

    public func updateNSView(_ nsView: DropReceiverNSView, context: Context) {
        nsView.onDropFiles = onDropFiles
    }

    public final class DropReceiverNSView: NSView {
        var onHoverChange: ((Bool) -> Void)?
        var onDropFiles: (([URL]) -> Void)?

        override init(frame frameRect: NSRect) {
            super.init(frame: frameRect)
            registerForDraggedTypes([.fileURL])
        }

        @available(*, unavailable)
        required init?(coder: NSCoder) {
            fatalError("init(coder:) has not been implemented")
        }

        public override func draggingEntered(_ sender: any NSDraggingInfo) -> NSDragOperation {
            let urls = StatusBarDropOverlayView.extractFileURLs(from: sender.draggingPasteboard)
            guard !urls.isEmpty else { return [] }
            onHoverChange?(true)
            return .copy
        }

        public override func draggingUpdated(_ sender: any NSDraggingInfo) -> NSDragOperation {
            let urls = StatusBarDropOverlayView.extractFileURLs(from: sender.draggingPasteboard)
            return urls.isEmpty ? [] : .copy
        }

        public override func draggingExited(_ sender: (any NSDraggingInfo)?) {
            onHoverChange?(false)
        }

        public override func draggingEnded(_ sender: any NSDraggingInfo) {
            onHoverChange?(false)
        }

        public override func performDragOperation(_ sender: any NSDraggingInfo) -> Bool {
            onHoverChange?(false)
            let urls = StatusBarDropOverlayView.extractFileURLs(from: sender.draggingPasteboard)
            guard !urls.isEmpty else { return false }
            onDropFiles?(urls)
            return true
        }
    }
}

public enum DropShelfPhase: Equatable {
    case awaitingDrop
    case sending(summary: String)
    case succeeded(summary: String)
    case failed(message: String)
}

@MainActor
public final class DropShelfController: ObservableObject {
    @Published public private(set) var phase: DropShelfPhase = .awaitingDrop
    @Published public var isDropTargeted = false

    private let appModel: AppModel
    private var panel: NSPanel?
    private var watchdogTask: Task<Void, Never>?
    private var autoHideTask: Task<Void, Never>?
    private var hideGraceTask: Task<Void, Never>?

    public init(appModel: AppModel) {
        self.appModel = appModel
    }

    public func showForIncomingDrag(anchorScreenRect: NSRect?) {
        hideGraceTask?.cancel()
        hideGraceTask = nil
        autoHideTask?.cancel()
        autoHideTask = nil

        if case .sending = phase {
            return
        }
        phase = .awaitingDrop

        let panel = ensurePanel()
        position(panel: panel, anchorScreenRect: anchorScreenRect)
        panel.orderFrontRegardless()

        if appModel.peers.isEmpty && !appModel.isDiscovering {
            appModel.refreshPeers(timeoutMs: 1400)
        }
        startMouseWatchdog()
    }

    public func notifyMouseUp() {
        guard case .awaitingDrop = phase else { return }
        scheduleHideAfterGrace()
    }

    public func handleDroppedFiles(_ rawURLs: [URL]) {
        hideGraceTask?.cancel()
        hideGraceTask = nil
        watchdogTask?.cancel()
        watchdogTask = nil

        let expanded = expandDroppedFileURLs(rawURLs)
        guard !expanded.isEmpty else {
            phase = .failed(message: "未检测到可发送的常规文件")
            scheduleAutoHide(afterSeconds: 2.2)
            return
        }

        let summary = expanded.count == 1
            ? expanded[0].lastPathComponent
            : "\(expanded[0].lastPathComponent) 等 \(expanded.count) 个文件"
        phase = .sending(summary: summary)

        let target = appModel.selectedPeer?.socketAddress
        Task { [weak self] in
            guard let self else { return }
            let result = await self.appModel.sendFiles(expanded, targetOverride: target)
            switch result {
            case let .success(report):
                self.phase = .succeeded(
                    summary: "已发送 \(report.filesSent) 个文件至 \(report.peerLabel)"
                )
                self.scheduleAutoHide(afterSeconds: 2.4)
            case let .failure(error):
                self.phase = .failed(message: error.localizedDescription)
                self.scheduleAutoHide(afterSeconds: 3.5)
            }
        }
    }

    public func hideImmediately() {
        watchdogTask?.cancel()
        watchdogTask = nil
        autoHideTask?.cancel()
        autoHideTask = nil
        hideGraceTask?.cancel()
        hideGraceTask = nil
        isDropTargeted = false
        panel?.orderOut(nil)
        phase = .awaitingDrop
    }

    private func ensurePanel() -> NSPanel {
        if let existing = panel {
            return existing
        }
        let content = DropShelfView(appModel: appModel, controller: self)
        let hosting = NSHostingView(rootView: content)
        let size = NSSize(width: 336, height: 224)
        hosting.frame = NSRect(origin: .zero, size: size)

        let created = NSPanel(
            contentRect: NSRect(origin: .zero, size: size),
            styleMask: [.borderless, .nonactivatingPanel],
            backing: .buffered,
            defer: false
        )
        created.isFloatingPanel = true
        created.level = .statusBar
        created.collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary, .transient]
        created.isOpaque = false
        created.backgroundColor = .clear
        created.hasShadow = true
        created.hidesOnDeactivate = false
        created.contentView = hosting
        self.panel = created
        return created
    }

    private func position(panel: NSPanel, anchorScreenRect: NSRect?) {
        let size = panel.frame.size
        let targetScreen = NSScreen.screens.first { screen in
            if let anchor = anchorScreenRect {
                return screen.frame.intersects(anchor)
            }
            return screen.frame.contains(NSEvent.mouseLocation)
        } ?? NSScreen.main ?? NSScreen.screens.first

        guard let visible = targetScreen?.visibleFrame else { return }
        let x: CGFloat
        let y: CGFloat
        if let anchor = anchorScreenRect {
            let desiredX = anchor.midX - size.width / 2
            x = min(max(desiredX, visible.minX + 8), visible.maxX - size.width - 8)
            y = anchor.minY - size.height - 8
        } else {
            x = visible.midX - size.width / 2
            y = visible.maxY - size.height - 10
        }
        panel.setFrameOrigin(NSPoint(x: x, y: y))
    }

    private func startMouseWatchdog() {
        watchdogTask?.cancel()
        watchdogTask = Task { [weak self] in
            while !Task.isCancelled {
                try? await Task.sleep(for: .milliseconds(180))
                if Task.isCancelled { return }
                guard let self else { return }
                guard case .awaitingDrop = self.phase else { return }
                let leftMousePressed = (NSEvent.pressedMouseButtons & 1) != 0
                if !leftMousePressed && !self.isDropTargeted {
                    self.scheduleHideAfterGrace()
                    return
                }
            }
        }
    }

    private func scheduleHideAfterGrace() {
        guard hideGraceTask == nil else { return }
        hideGraceTask = Task { [weak self] in
            try? await Task.sleep(for: .milliseconds(260))
            if Task.isCancelled { return }
            guard let self else { return }
            self.hideGraceTask = nil
            if case .awaitingDrop = self.phase, !self.isDropTargeted {
                self.hideImmediately()
            }
        }
    }

    private func scheduleAutoHide(afterSeconds: Double) {
        autoHideTask?.cancel()
        autoHideTask = Task { [weak self] in
            try? await Task.sleep(for: .seconds(afterSeconds))
            if Task.isCancelled { return }
            self?.hideImmediately()
        }
    }
}

private struct DropShelfView: View {
    @ObservedObject var appModel: AppModel
    @ObservedObject var controller: DropShelfController

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            HStack(spacing: 8) {
                Image(systemName: "paperplane.circle.fill")
                    .font(.system(size: 18))
                    .foregroundStyle(.blue)
                VStack(alignment: .leading, spacing: 1) {
                    Text("MiConnectLite 快传接收框")
                        .font(.system(size: 13, weight: .semibold))
                    Text(targetLabel)
                        .font(.system(size: 11))
                        .foregroundStyle(.secondary)
                        .lineLimit(1)
                }
                Spacer()
                Button {
                    controller.hideImmediately()
                } label: {
                    Image(systemName: "xmark.circle.fill")
                        .font(.system(size: 14))
                        .foregroundStyle(.secondary)
                }
                .buttonStyle(.plain)
            }

            if !appModel.peers.isEmpty {
                ScrollView(.horizontal, showsIndicators: false) {
                    HStack(spacing: 6) {
                        ForEach(appModel.peers) { peer in
                            let selected = appModel.selectedPeer?.id == peer.id
                            Button {
                                appModel.selectPeer(peer)
                            } label: {
                                HStack(spacing: 4) {
                                    Circle()
                                        .fill(peer.sameAccount ? Color.green : Color.orange)
                                        .frame(width: 6, height: 6)
                                    Text(peer.name)
                                        .font(.system(size: 11, weight: selected ? .semibold : .regular))
                                }
                                .padding(.horizontal, 8)
                                .padding(.vertical, 4)
                                .background(
                                    Capsule()
                                        .fill(selected ? Color.accentColor.opacity(0.22) : Color.primary.opacity(0.06))
                                )
                                .overlay(
                                    Capsule()
                                        .stroke(selected ? Color.accentColor : Color.clear, lineWidth: 1)
                                )
                            }
                            .buttonStyle(.plain)
                        }
                    }
                }
            }

            ZStack {
                RoundedRectangle(cornerRadius: 12, style: .continuous)
                    .fill(
                        controller.isDropTargeted
                            ? Color.accentColor.opacity(0.16)
                            : Color.primary.opacity(0.04)
                    )
                    .overlay(
                        RoundedRectangle(cornerRadius: 12, style: .continuous)
                            .strokeBorder(
                                style: StrokeStyle(lineWidth: 1.5, dash: [6, 4])
                            )
                            .foregroundStyle(
                                controller.isDropTargeted ? Color.accentColor : Color.secondary.opacity(0.45)
                            )
                    )

                phaseContent

                if case .awaitingDrop = controller.phase {
                    FileDropTargetView(isTargeted: $controller.isDropTargeted) { urls in
                        controller.handleDroppedFiles(urls)
                    }
                }
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
        }
        .padding(14)
        .frame(width: 336, height: 224)
        .background(.ultraThinMaterial, in: RoundedRectangle(cornerRadius: 16, style: .continuous))
        .overlay(
            RoundedRectangle(cornerRadius: 16, style: .continuous)
                .stroke(Color.primary.opacity(0.12), lineWidth: 1)
        )
        .shadow(color: .black.opacity(0.22), radius: 18, x: 0, y: 8)
    }

    private var targetLabel: String {
        if let peer = appModel.selectedPeer {
            let tag = peer.sameAccount ? "同账号免确认" : "局域网直连"
            return "目标: \(peer.name) · \(tag)"
        }
        return appModel.isDiscovering ? "正在搜索附近小米手机…" : "松开后自动搜索并发送到附近小米手机"
    }

    @ViewBuilder
    private var phaseContent: some View {
        switch controller.phase {
        case .awaitingDrop:
            VStack(spacing: 6) {
                Image(systemName: controller.isDropTargeted ? "arrow.down.doc.fill" : "arrow.up.doc")
                    .font(.system(size: 26))
                    .foregroundStyle(controller.isDropTargeted ? .blue : .secondary)
                Text(controller.isDropTargeted ? "松开立即发送" : "拖放文件或文件夹到此处")
                    .font(.system(size: 13, weight: .medium))
                Text("支持多文件，同账号设备免确认直达")
                    .font(.system(size: 11))
                    .foregroundStyle(.secondary)
            }
        case let .sending(summary):
            VStack(spacing: 8) {
                ProgressView()
                    .controlSize(.regular)
                Text("正在发送到手机…")
                    .font(.system(size: 13, weight: .medium))
                Text(summary)
                    .font(.system(size: 11))
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
            }
        case let .succeeded(summary):
            VStack(spacing: 6) {
                Image(systemName: "checkmark.circle.fill")
                    .font(.system(size: 26))
                    .foregroundStyle(.green)
                Text("发送成功")
                    .font(.system(size: 13, weight: .semibold))
                Text(summary)
                    .font(.system(size: 11))
                    .foregroundStyle(.secondary)
                    .multilineTextAlignment(.center)
                    .lineLimit(2)
            }
            .padding(.horizontal, 8)
        case let .failed(message):
            VStack(spacing: 6) {
                Image(systemName: "exclamationmark.triangle.fill")
                    .font(.system(size: 24))
                    .foregroundStyle(.orange)
                Text("发送失败")
                    .font(.system(size: 13, weight: .semibold))
                Text(message)
                    .font(.system(size: 11))
                    .foregroundStyle(.secondary)
                    .multilineTextAlignment(.center)
                    .lineLimit(3)
            }
            .padding(.horizontal, 8)
        }
    }
}
