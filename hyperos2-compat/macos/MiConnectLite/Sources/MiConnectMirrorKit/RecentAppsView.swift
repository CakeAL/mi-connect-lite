import MiConnectCore
import SwiftUI

struct RecentAppsView: View {
    let options: MirrorStartOptions
    let open: (String, String) -> Void
    @State private var apps: [RecentPhoneApp] = []
    @State private var package = ""
    @State private var loading = true
    @State private var failed = false
    @State private var refresh = 0

    private var manualPackage: String {
        package.trimmingCharacters(in: .whitespacesAndNewlines)
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            HStack {
                Text("最近使用的手机应用").font(.headline)
                Spacer()
                Button { refresh += 1 } label: {
                    Label("刷新", systemImage: "arrow.clockwise")
                }
                .disabled(loading)
            }
            if loading {
                ProgressView("正在读取手机应用…").frame(maxWidth: .infinity, maxHeight: .infinity)
            } else if apps.isEmpty {
                Text(failed ? "暂时无法读取最近应用，可以刷新或输入包名。" : "手机没有返回最近应用。")
                    .foregroundStyle(.secondary)
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
            } else {
                ScrollView {
                    VStack(spacing: 6) {
                        ForEach(apps, id: \.package) { app in
                            Button { open(app.package, app.name) } label: {
                                HStack(spacing: 10) {
                                    if let image = NSImage(data: app.icon) {
                                        Image(nsImage: image).resizable().scaledToFit().frame(width: 32, height: 32)
                                    } else {
                                        Image(systemName: "app").font(.title2).foregroundStyle(Color.accentColor)
                                            .frame(width: 32, height: 32)
                                    }
                                    VStack(alignment: .leading, spacing: 3) {
                                        Text(app.name).fontWeight(.medium)
                                        Text(app.package).font(.caption).foregroundStyle(.secondary)
                                    }
                                    .lineLimit(1)
                                    Spacer()
                                    Image(systemName: "arrow.up.forward").foregroundStyle(.secondary)
                                }
                                .padding(10)
                                .background(.quaternary, in: RoundedRectangle(cornerRadius: 10))
                                .contentShape(Rectangle())
                            }
                            .buttonStyle(.plain)
                        }
                    }
                }
            }
            Divider()
            HStack {
                TextField("其他应用的 Android 包名", text: $package)
                Button("打开") { open(manualPackage, manualPackage) }
                    .keyboardShortcut(.defaultAction)
                    .disabled(manualPackage.wholeMatch(of: /[A-Za-z][A-Za-z0-9_]*(\.[A-Za-z][A-Za-z0-9_]*)+/) == nil)
            }
        }
        .padding(18)
        .frame(width: 360, height: 390)
        .task(id: refresh) {
            loading = true
            let options = options
            let result = await Task.detached { try? RustCore.recentPhoneApps(options) }.value
            guard !Task.isCancelled else { return }
            apps = result ?? []
            failed = result == nil
            loading = false
        }
    }
}
