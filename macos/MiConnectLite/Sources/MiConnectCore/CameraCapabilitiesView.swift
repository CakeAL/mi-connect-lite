import SwiftUI

struct CameraCapabilitiesView: View {
    let options: MirrorStartOptions
    @State private var lenses: [PhoneLens] = []
    @State private var failure: String?
    @State private var refresh = 0

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            Divider()
            if let failure {
                Text(failure).foregroundStyle(.secondary)
            } else if lenses.isEmpty {
                HStack {
                    ProgressView().controlSize(.small)
                    Text("正在读取手机镜头参数…")
                }
            } else {
                ForEach(lenses, id: \.cameraId) { lens in
                    HStack {
                        Label(lens.title, systemImage: lens.facing == "front" ? "camera.rotate" : "camera")
                        Spacer()
                        if let fps = lens.maxFps {
                            Text("最高 \(fps) fps").foregroundStyle(.secondary)
                        }
                    }
                    Text(lens.sizes.joined(separator: " · "))
                        .font(.system(size: 10))
                        .foregroundStyle(.secondary)
                        .fixedSize(horizontal: false, vertical: true)
                }
            }
            HStack {
                Text("仅查看参数，尚不支持视频输出").foregroundStyle(.secondary)
                Spacer()
                Button("刷新") { refresh += 1 }
                    .buttonStyle(.link)
                    .disabled(lenses.isEmpty && failure == nil)
            }
        }
        .font(.system(size: 11))
        .task(id: refresh) {
            lenses = []
            failure = nil
            do {
                let result = try await Task.detached { [options] in
                    try RustCore.cameraLenses(options)
                }.value
                guard !Task.isCancelled else { return }
                lenses = result
            } catch {
                guard !Task.isCancelled else { return }
                failure = "无法读取镜头参数，请检查手机的跨装置相机开关和同账号连接。"
            }
        }
    }
}
