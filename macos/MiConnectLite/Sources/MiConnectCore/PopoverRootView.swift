import AppKit
import SwiftUI

public enum RootTab: String, CaseIterable, Identifiable {
    case transfer = "互传"
    case clipboard = "剪贴板"
    case account = "账号"
    case settings = "设置"

    public var id: String { rawValue }
}

public struct PopoverRootView: View {
    @ObservedObject var appModel: AppModel
    @State private var selectedTab: RootTab = .transfer
    @State private var isInlineDropTargeted = false

    public init(appModel: AppModel) {
        self.appModel = appModel
    }

    public var body: some View {
        VStack(spacing: 0) {
            headerBar
            Divider()
            if let banner = appModel.bannerMessage {
                bannerView(text: banner, isError: appModel.bannerIsError)
            }
            Picker("", selection: $selectedTab) {
                ForEach(RootTab.allCases) { tab in
                    Text(tab.rawValue).tag(tab)
                }
            }
            .pickerStyle(.segmented)
            .padding(.horizontal, 14)
            .padding(.vertical, 10)

            Divider()

            Group {
                switch selectedTab {
                case .transfer:
                    transferTab
                case .clipboard:
                    clipboardTab
                case .account:
                    accountTab
                case .settings:
                    settingsTab
                }
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
        }
        .frame(width: 390, height: 540)
    }

    private var headerBar: some View {
        HStack(spacing: 10) {
            AppBrandIconView(size: 26)

            VStack(alignment: .leading, spacing: 2) {
                HStack(spacing: 6) {
                    Text("MiConnectLite")
                        .font(.system(size: 14, weight: .semibold))
                    statusPill
                }
                Text(serviceSubtitle)
                    .font(.system(size: 11))
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
            }

            Spacer()

            Button {
                if appModel.isServiceRunning {
                    appModel.stopService()
                } else {
                    appModel.startService()
                }
            } label: {
                Text(appModel.isServiceRunning ? "停止" : "启动")
                    .font(.system(size: 11, weight: .medium))
            }
            .buttonStyle(.bordered)
            .controlSize(.small)
            .disabled(appModel.isServiceTransitioning)
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 10)
    }

    private var statusPill: some View {
        HStack(spacing: 4) {
            Circle()
                .fill(appModel.isServiceRunning ? Color.green : Color.gray)
                .frame(width: 6, height: 6)
            Text(appModel.isServiceRunning ? "在线" : "未运行")
                .font(.system(size: 10, weight: .medium))
        }
        .padding(.horizontal, 6)
        .padding(.vertical, 2)
        .background(Color.primary.opacity(0.06), in: Capsule())
    }

    private var serviceSubtitle: String {
        if let status = appModel.serviceStatus, status.running {
            let acct = status.uidHashHex == "0000" ? "未登录" : "账号 \(status.uidHashHex)"
            return "DID \(status.didShort) · 端口 \(status.listenPort) · \(acct)"
        }
        return appModel.isServiceTransitioning ? "正在切换服务状态…" : "原生服务未启动"
    }

    private func bannerView(text: String, isError: Bool) -> some View {
        HStack(spacing: 8) {
            Image(systemName: isError ? "exclamationmark.triangle.fill" : "checkmark.circle.fill")
                .foregroundStyle(isError ? .orange : .green)
            Text(text)
                .font(.system(size: 11))
                .lineLimit(2)
            Spacer()
            Button {
                appModel.bannerMessage = nil
            } label: {
                Image(systemName: "xmark")
                    .font(.system(size: 10, weight: .semibold))
                    .foregroundStyle(.secondary)
            }
            .buttonStyle(.plain)
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 7)
        .background((isError ? Color.orange : Color.green).opacity(0.12))
    }

    private var transferTab: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 12) {
                deviceListSection
                sendDropSection
                transferHistorySection
            }
            .padding(14)
        }
    }

    private var deviceListSection: some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack {
                Text("附近小米设备")
                    .font(.system(size: 12, weight: .semibold))
                Spacer()
                if appModel.isDiscovering {
                    ProgressView()
                        .controlSize(.small)
                }
                Button {
                    appModel.refreshPeers()
                } label: {
                    Label("刷新", systemImage: "arrow.clockwise")
                        .font(.system(size: 11))
                }
                .buttonStyle(.borderless)
                .disabled(appModel.isDiscovering)
            }

            if appModel.peers.isEmpty {
                HStack {
                    Text("暂未发现设备。请确保手机在同一 Wi-Fi 且已亮屏开启小米互传。")
                        .font(.system(size: 11))
                        .foregroundStyle(.secondary)
                    Spacer()
                }
                .padding(10)
                .background(Color.primary.opacity(0.04), in: RoundedRectangle(cornerRadius: 8))
            } else {
                VStack(spacing: 6) {
                    ForEach(appModel.peers) { peer in
                        let isSelected = appModel.selectedPeer?.id == peer.id
                        HStack(spacing: 8) {
                            HStack(spacing: 8) {
                                Image(systemName: "iphone")
                                    .font(.system(size: 15))
                                    .foregroundStyle(isSelected ? .blue : .secondary)
                                VStack(alignment: .leading, spacing: 1) {
                                    HStack(spacing: 6) {
                                        Text(peer.name)
                                            .font(.system(size: 12, weight: .medium))
                                        if peer.sameAccount {
                                            Text("同账号")
                                                .font(.system(size: 9, weight: .semibold))
                                                .padding(.horizontal, 5)
                                                .padding(.vertical, 1)
                                                .background(Color.green.opacity(0.18), in: Capsule())
                                                .foregroundStyle(.green)
                                        }
                                    }
                                    Text("\(peer.did) · \(peer.socketAddress)")
                                        .font(.system(size: 10))
                                        .foregroundStyle(.secondary)
                                }
                                Spacer()
                            }
                            .contentShape(Rectangle())
                            .onTapGesture {
                                appModel.selectPeer(peer)
                            }
                            if peer.sameAccount {
                                Button {
                                    appModel.selectPeer(peer)
                                    appModel.openMirror(for: peer)
                                } label: {
                                    Label(appModel.isMirrorOpen ? "查看投屏" : "妙享桌面", systemImage: "iphone.and.arrow.forward")
                                        .font(.system(size: 10, weight: .semibold))
                                }
                                .buttonStyle(.bordered)
                                .controlSize(.mini)
                            }
                            if isSelected {
                                Image(systemName: "checkmark.circle.fill")
                                    .foregroundStyle(.blue)
                            }
                        }
                        .padding(8)
                        .background(
                            RoundedRectangle(cornerRadius: 8)
                                .fill(isSelected ? Color.accentColor.opacity(0.12) : Color.primary.opacity(0.04))
                        )
                    }
                }
            }
        }
    }

    private var sendDropSection: some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack {
                Text("发送文件")
                    .font(.system(size: 12, weight: .semibold))
                Spacer()
                if appModel.selectedPeer == nil, appModel.effectiveClipboardTargetAddress != nil {
                    Button {
                        appModel.openMirror()
                    } label: {
                        Label("妙享桌面", systemImage: "iphone.and.arrow.forward")
                            .font(.system(size: 11))
                    }
                    .buttonStyle(.bordered)
                    .controlSize(.small)
                }
                Button("选择文件…") {
                    chooseFilesAndSend()
                }
                .buttonStyle(.borderedProminent)
                .controlSize(.small)
                .disabled(appModel.isSending)
            }

            ZStack {
                RoundedRectangle(cornerRadius: 10, style: .continuous)
                    .fill(isInlineDropTargeted ? Color.accentColor.opacity(0.14) : Color.primary.opacity(0.035))
                    .overlay(
                        RoundedRectangle(cornerRadius: 10, style: .continuous)
                            .strokeBorder(style: StrokeStyle(lineWidth: 1.2, dash: [5, 3]))
                            .foregroundStyle(isInlineDropTargeted ? Color.accentColor : Color.secondary.opacity(0.4))
                    )

                if appModel.isSending {
                    HStack(spacing: 8) {
                        ProgressView().controlSize(.small)
                        Text("正在发送文件…")
                            .font(.system(size: 12))
                    }
                } else {
                    VStack(spacing: 4) {
                        Image(systemName: "arrow.up.doc.on.clipboard")
                            .font(.system(size: 18))
                            .foregroundStyle(.secondary)
                        Text("拖拽文件到这里，或任意处拖拽触发顶部悬浮框")
                            .font(.system(size: 11))
                            .foregroundStyle(.secondary)
                    }
                }

                FileDropTargetView(isTargeted: $isInlineDropTargeted) { urls in
                    Task {
                        await appModel.sendFiles(urls)
                    }
                }
            }
            .frame(height: 76)
        }
    }

    private var transferHistorySection: some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack {
                Text("传输记录")
                    .font(.system(size: 12, weight: .semibold))
                Spacer()
                Button("打开接收目录") {
                    appModel.openInboxFolder()
                }
                .buttonStyle(.borderless)
                .font(.system(size: 11))
            }

            if appModel.transfers.isEmpty {
                Text("本次启动暂无收发记录")
                    .font(.system(size: 11))
                    .foregroundStyle(.secondary)
                    .padding(.vertical, 6)
            } else {
                VStack(spacing: 6) {
                    ForEach(appModel.transfers) { item in
                        HStack(spacing: 8) {
                            Image(systemName: item.direction == .incoming ? "arrow.down.circle.fill" : "arrow.up.circle.fill")
                                .foregroundStyle(item.direction == .incoming ? .green : .blue)
                            VStack(alignment: .leading, spacing: 2) {
                                Text(item.title)
                                    .font(.system(size: 12, weight: .medium))
                                    .lineLimit(1)
                                HStack(spacing: 6) {
                                    Text(item.detail)
                                    if item.bytes > 0 {
                                        Text("· \(ByteCountFormatter.string(fromByteCount: Int64(item.bytes), countStyle: .file))")
                                    }
                                }
                                .font(.system(size: 10))
                                .foregroundStyle(.secondary)
                                .lineLimit(1)
                                if case let .failed(reason) = item.status {
                                    Text(reason)
                                        .font(.system(size: 10))
                                        .foregroundStyle(.orange)
                                        .lineLimit(2)
                                }
                            }
                            Spacer()
                            if let path = item.path, FileManager.default.fileExists(atPath: path) {
                                Button {
                                    NSWorkspace.shared.activateFileViewerSelecting([URL(fileURLWithPath: path)])
                                } label: {
                                    Image(systemName: "folder")
                                        .font(.system(size: 11))
                                }
                                .buttonStyle(.borderless)
                                .help("在访达中显示")
                            }
                        }
                        .padding(8)
                        .background(Color.primary.opacity(0.035), in: RoundedRectangle(cornerRadius: 8))
                    }
                }
            }
        }
    }

    private var clipboardTab: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 12) {
                VStack(alignment: .leading, spacing: 8) {
                    Toggle("启用跨设备剪贴板同步", isOn: Binding(
                        get: { appModel.clipboardEnabled },
                        set: { newValue in
                            appModel.clipboardEnabled = newValue
                            appModel.restartService()
                        }
                    ))
                    .font(.system(size: 12, weight: .medium))

                    Text("已内置 macOS 密码管理器敏感类型过滤（Concealed / Transient）与 SHA-256 防回环，短文本通过 00150323 MessageCenter 实时同步。")
                        .font(.system(size: 11))
                        .foregroundStyle(.secondary)

                    HStack(spacing: 8) {
                        TextField("可选直连地址 (例如 192.168.1.2:38911)", text: $appModel.manualPeerAddress)
                            .textFieldStyle(.roundedBorder)
                            .font(.system(size: 11))
                    }

                    HStack(spacing: 8) {
                        Button {
                            appModel.connectClipboard()
                        } label: {
                            if appModel.isConnectingClipboard {
                                HStack(spacing: 4) {
                                    ProgressView().controlSize(.mini)
                                    Text("正在连接…")
                                }
                            } else {
                                Text(appModel.serviceStatus?.clipboardActive == true ? "重新连接剪贴板" : "主动连接手机剪贴板")
                            }
                        }
                        .buttonStyle(.borderedProminent)
                        .controlSize(.small)
                        .disabled(!appModel.isServiceRunning || appModel.isConnectingClipboard || appModel.effectiveClipboardTargetAddress == nil)

                        if appModel.serviceStatus?.clipboardActive == true {
                            Button("断开") {
                                appModel.disconnectClipboard()
                            }
                            .buttonStyle(.bordered)
                            .controlSize(.small)
                        }
                    }

                    if let status = appModel.serviceStatus {
                        HStack(spacing: 6) {
                            Circle()
                                .fill((status.meshSynced || status.clipboardActive) ? Color.green : Color.secondary)
                                .frame(width: 7, height: 7)
                            Text(clipboardStatusText(status))
                                .font(.system(size: 11))
                                .foregroundStyle(.secondary)
                        }
                        if let err = status.lastError, !err.isEmpty {
                            Text("最近错误: \(err)")
                                .font(.system(size: 10))
                                .foregroundStyle(.orange)
                                .lineLimit(2)
                        }
                    }
                }
                .padding(10)
                .background(Color.primary.opacity(0.04), in: RoundedRectangle(cornerRadius: 10))

                Text("剪贴板同步日志")
                    .font(.system(size: 12, weight: .semibold))

                if appModel.clipboardLogs.isEmpty {
                    Text("暂未收到或发出剪贴板更新")
                        .font(.system(size: 11))
                        .foregroundStyle(.secondary)
                } else {
                    VStack(spacing: 6) {
                        ForEach(appModel.clipboardLogs) { item in
                            HStack(alignment: .top, spacing: 8) {
                                Image(systemName: item.direction == .incoming ? "doc.on.clipboard.fill" : "arrow.up.forward.square")
                                    .foregroundStyle(item.direction == .incoming ? .green : .blue)
                                VStack(alignment: .leading, spacing: 2) {
                                    Text(item.summary)
                                        .font(.system(size: 11, weight: .medium))
                                    Text(item.detail)
                                        .font(.system(size: 11))
                                        .foregroundStyle(.secondary)
                                        .lineLimit(3)
                                }
                                Spacer()
                            }
                            .padding(8)
                            .background(Color.primary.opacity(0.035), in: RoundedRectangle(cornerRadius: 8))
                        }
                    }
                }
            }
            .padding(14)
        }
    }

    private func clipboardStatusText(_ status: ServiceStatus) -> String {
        if status.meshSynced {
            return "00150323 Mesh 已同步"
        }
        if status.clipboardActive, let addr = status.clipboardPeerAddr {
            return "已连接至 \(addr)"
        }
        return "等待手机或主动连接建立剪贴板通道"
    }

    private var accountTab: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 12) {
                accountStatusCard
                qrLoginSection
            }
            .padding(14)
        }
    }

    private var accountStatusCard: some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack {
                Text("当前小米账号凭据")
                    .font(.system(size: 12, weight: .semibold))
                Spacer()
                Button("刷新状态") {
                    appModel.refreshAccountStatus()
                }
                .buttonStyle(.borderless)
                .font(.system(size: 11))
            }

            if let acct = appModel.accountStatus {
                VStack(alignment: .leading, spacing: 5) {
                    infoRow("登录状态", acct.loggedIn ? "已登录（\(acct.source)）" : "未登录")
                    if let uid = acct.userIdMasked {
                        infoRow("小米账号", uid)
                    }
                    infoRow("UID Hash", acct.uidHashHex)
                    infoRow("云端证书", acct.certEnrolled ? "已签发（Cert2/Cert3）" : "未签发")
                    if let did = acct.didShort {
                        infoRow("设备 DID", did)
                    }
                    Text("凭据路径: \(acct.accountPath)")
                        .font(.system(size: 10))
                        .foregroundStyle(.secondary)
                        .textSelection(.enabled)
                }

                HStack(spacing: 8) {
                    if acct.loggedIn {
                        Button(acct.certEnrolled ? "刷新设备证书" : "签发设备证书") {
                            appModel.enrollCert(force: acct.certEnrolled)
                        }
                        .buttonStyle(.bordered)
                        .controlSize(.small)

                        Button("退出账号") {
                            appModel.logout(removeCert: true)
                        }
                        .buttonStyle(.bordered)
                        .controlSize(.small)
                    }
                }
                .padding(.top, 4)
            } else {
                ProgressView()
                    .controlSize(.small)
            }
        }
        .padding(12)
        .background(Color.primary.opacity(0.04), in: RoundedRectangle(cornerRadius: 10))
    }

    private var qrLoginSection: some View {
        VStack(alignment: .leading, spacing: 10) {
            Text("小米账号扫码登录")
                .font(.system(size: 12, weight: .semibold))

            switch appModel.qrState {
            case .idle:
                Text("使用手机小米账号 / 浏览器扫一扫确认登录，自动保存凭据（0600 权限）并签发同账号设备证书，开启免确认互传。")
                    .font(.system(size: 11))
                    .foregroundStyle(.secondary)
                Button("生成登录二维码") {
                    appModel.startQrLogin()
                }
                .buttonStyle(.borderedProminent)
            case .starting, .enrolling:
                HStack(spacing: 8) {
                    ProgressView().controlSize(.small)
                    Text(appModel.qrState == .enrolling ? "正在签发设备证书…" : "正在向小米 Passport 请求二维码…")
                        .font(.system(size: 12))
                }
            case let .waitingScan(session, remaining):
                VStack(spacing: 8) {
                    QRCodeView(content: session.loginUrl, size: 170)
                    Text(session.qrTips.isEmpty ? "请使用手机扫描二维码并确认登录" : session.qrTips)
                        .font(.system(size: 11))
                        .multilineTextAlignment(.center)
                    Text("剩余有效期 \(remaining)s")
                        .font(.system(size: 11, weight: .medium))
                        .foregroundStyle(.secondary)
                    HStack(spacing: 8) {
                        Button("浏览器打开") {
                            if let url = URL(string: session.qrImageUrl) {
                                NSWorkspace.shared.open(url)
                            }
                        }
                        .buttonStyle(.bordered)
                        .controlSize(.small)
                        Button("刷新二维码") {
                            appModel.startQrLogin()
                        }
                        .buttonStyle(.bordered)
                        .controlSize(.small)
                        Button("取消") {
                            appModel.cancelQrLogin()
                        }
                        .buttonStyle(.borderless)
                        .controlSize(.small)
                    }
                }
                .frame(maxWidth: .infinity)
            case let .failed(message):
                VStack(alignment: .leading, spacing: 8) {
                    Text("登录失败: \(message)")
                        .font(.system(size: 11))
                        .foregroundStyle(.orange)
                    Button("重新生成二维码") {
                        appModel.startQrLogin()
                    }
                    .buttonStyle(.borderedProminent)
                    .controlSize(.small)
                }
            }
        }
        .padding(12)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(Color.primary.opacity(0.04), in: RoundedRectangle(cornerRadius: 10))
    }

    private var settingsTab: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 12) {
                VStack(alignment: .leading, spacing: 8) {
                    Text("本机广播名称")
                        .font(.system(size: 12, weight: .semibold))
                    HStack {
                        TextField("设备名称", text: $appModel.deviceName)
                            .textFieldStyle(.roundedBorder)
                        Button("应用并重启") {
                            appModel.restartService()
                        }
                        .buttonStyle(.bordered)
                        .controlSize(.small)
                    }
                }

                Divider()

                VStack(alignment: .leading, spacing: 8) {
                    Text("接收目录")
                        .font(.system(size: 12, weight: .semibold))
                    HStack {
                        Text(appModel.inboxDir)
                            .font(.system(size: 11))
                            .foregroundStyle(.secondary)
                            .lineLimit(1)
                            .truncationMode(.middle)
                        Spacer()
                        Button("更改…") {
                            chooseInboxDirectory()
                        }
                        .buttonStyle(.bordered)
                        .controlSize(.small)
                    }
                    Text("默认使用 ~/MiConnect（无需反复请求“下载”文件夹权限）；如需保存到“下载”目录可手动更改。")
                        .font(.system(size: 10))
                        .foregroundStyle(.secondary)
                }

                Divider()

                Toggle("自动接收手机发来的文件", isOn: Binding(
                    get: { appModel.autoAccept },
                    set: {
                        appModel.autoAccept = $0
                        appModel.restartService()
                    }
                ))
                Toggle("使用已登录的小米账号证书（同账号免确认）", isOn: Binding(
                    get: { appModel.useAccount },
                    set: {
                        appModel.useAccount = $0
                        appModel.restartService()
                    }
                ))
                Toggle("拖拽文件时自动弹出顶部接收框", isOn: $appModel.dragAutoPopupEnabled)
                Toggle("接收/发送完成时发送系统通知", isOn: $appModel.notificationsEnabled)

                Divider()

                aboutSection

                Divider()

                HStack {
                    Button("查看运行日志") {
                        appModel.openLogFile()
                    }
                    .buttonStyle(.bordered)
                    Spacer()
                    Button("退出 MiConnectLite") {
                        appModel.shutdown()
                        NSApp.terminate(nil)
                    }
                    .buttonStyle(.bordered)
                }
            }
            .font(.system(size: 12))
            .padding(14)
        }
    }

    private var aboutSection: some View {
        VStack(alignment: .leading, spacing: 8) {
            Text("关于")
                .font(.system(size: 12, weight: .semibold))

            HStack(spacing: 10) {
                AppBrandIconView(size: 26)
                VStack(alignment: .leading, spacing: 2) {
                    HStack(spacing: 6) {
                        Text("MiConnectLite")
                            .font(.system(size: 12, weight: .semibold))
                        Text("v\(appModel.appVersion)")
                            .font(.system(size: 10, weight: .medium))
                            .padding(.horizontal, 6)
                            .padding(.vertical, 1)
                            .background(Color.primary.opacity(0.08), in: Capsule())
                    }
                    Text("独立第三方跨端互操作客户端（Rust + SwiftUI，非官方）")
                        .font(.system(size: 10))
                        .foregroundStyle(.secondary)
                }
                Spacer()
            }

            HStack(spacing: 8) {
                Button {
                    appModel.openGitHubRepository()
                } label: {
                    Label("GitHub", systemImage: "arrow.up.right.square")
                        .font(.system(size: 11))
                }
                .buttonStyle(.bordered)
                .controlSize(.small)

                Button {
                    appModel.checkForUpdates()
                } label: {
                    HStack(spacing: 5) {
                        if case .checking = appModel.updateState {
                            ProgressView()
                                .controlSize(.mini)
                        } else {
                            Image(systemName: "arrow.triangle.2.circlepath")
                        }
                        Text("检查更新")
                    }
                    .font(.system(size: 11))
                }
                .buttonStyle(.bordered)
                .controlSize(.small)
                .disabled(appModel.updateState == .checking)

                Spacer()
            }

            updateStatusView
        }
    }

    @ViewBuilder
    private var updateStatusView: some View {
        switch appModel.updateState {
        case .idle:
            EmptyView()
        case .checking:
            Text("正在从 GitHub 检查更新…")
                .font(.system(size: 10))
                .foregroundStyle(.secondary)
        case let .upToDate(current, latest):
            Text(
                latest == nil
                    ? "当前版本 v\(current)（GitHub 暂未发布正式 Release）"
                    : "已是最新版本（v\(current)）"
            )
            .font(.system(size: 10))
            .foregroundStyle(.secondary)
        case let .updateAvailable(latest, url, _):
            HStack(spacing: 6) {
                Text("发现新版本 \(latest)")
                    .font(.system(size: 10, weight: .medium))
                    .foregroundStyle(.green)
                Spacer()
                Button("前往下载") {
                    appModel.openURL(url)
                }
                .buttonStyle(.link)
                .font(.system(size: 10, weight: .medium))
            }
        case let .failed(message):
            Text(message)
                .font(.system(size: 10))
                .foregroundStyle(.orange)
                .lineLimit(2)
        }
    }

    private func infoRow(_ title: String, _ value: String) -> some View {
        HStack {
            Text(title)
                .font(.system(size: 11))
                .foregroundStyle(.secondary)
                .frame(width: 68, alignment: .leading)
            Text(value)
                .font(.system(size: 11, weight: .medium))
                .lineLimit(1)
            Spacer()
        }
    }

    private func chooseFilesAndSend() {
        let panel = NSOpenPanel()
        panel.canChooseFiles = true
        panel.canChooseDirectories = true
        panel.allowsMultipleSelection = true
        panel.prompt = "发送到手机"
        NSApp.activate(ignoringOtherApps: true)
        if panel.runModal() == .OK, !panel.urls.isEmpty {
            let urls = panel.urls
            Task {
                await appModel.sendFiles(urls)
            }
        }
    }

    private func chooseInboxDirectory() {
        let panel = NSOpenPanel()
        panel.canChooseFiles = false
        panel.canChooseDirectories = true
        panel.canCreateDirectories = true
        panel.allowsMultipleSelection = false
        panel.prompt = "选择目录"
        NSApp.activate(ignoringOtherApps: true)
        if panel.runModal() == .OK, let url = panel.url {
            appModel.setCustomInboxDir(url.path)
            appModel.restartService()
        }
    }
}
