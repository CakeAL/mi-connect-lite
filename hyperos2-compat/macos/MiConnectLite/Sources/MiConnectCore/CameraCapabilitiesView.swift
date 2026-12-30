import SwiftUI

struct CameraCapabilitiesView: View {
    let options: MirrorStartOptions
    let onPreview: (PhoneLens) -> Void
    @State private var lenses: [PhoneLens] = []
    @State private var failure: String?
    @State private var refresh = 0
    @State private var testing: UInt32?
    @State private var testStatus: String?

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
                        if testing == lens.cameraId {
                            ProgressView().controlSize(.small)
                        } else {
                            Button("预览") { onPreview(lens) }
                                .buttonStyle(.link)
                                .disabled(testing != nil)
                                .accessibilityLabel("预览" + lens.title)
                            Button("测试") { test(lens) }
                                .buttonStyle(.link)
                                .disabled(testing != nil)
                                .accessibilityLabel("测试" + lens.title)
                        }
                    }
                    Text(lens.sizes.joined(separator: " · "))
                        .font(.system(size: 10))
                        .foregroundStyle(.secondary)
                        .fixedSize(horizontal: false, vertical: true)
                }
            }
            if let testStatus {
                Text(testStatus).fixedSize(horizontal: false, vertical: true)
            }
            HStack {
                Text("支持实时画面预览与切镜头，暂不支持作为系统虚拟摄像头。")
                    .fixedSize(horizontal: false, vertical: true).foregroundStyle(.secondary)
                Spacer()
                Button("刷新") { refresh += 1 }
                    .buttonStyle(.link)
                    .disabled(testing != nil || (lenses.isEmpty && failure == nil))
            }
        }
        .font(.system(size: 11))
        .task(id: refresh) {
            lenses = []
            failure = nil
            testStatus = nil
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

    private func test(_ lens: PhoneLens) {
        testing = lens.cameraId
        testStatus = "正在请求" + lens.title + "…"
        Task {
            defer { testing = nil }
            do {
                let result = try await Task.detached { [options] in
                    try RustCore.testCameraLens(options, id: lens.cameraId)
                }.value
                let streamNote: String
                if result.videoFrameReceived == true {
                    let size = if let w = result.streamWidth, let h = result.streamHeight {
                        "\(w)×\(h) "
                    } else {
                        ""
                    }
                    let codec = result.videoCodec?.uppercased() ?? "视频"
                    streamNote = "已收到 \(size)\(codec) 首帧，"
                } else {
                    streamNote = "已打开并关闭，"
                }
                testStatus = lens.title + streamNote +
                    (result.releaseConfirmed ? "硬件已释放。" : "手机尚未确认硬件释放。")
            } catch {
                testStatus = lens.title + "测试失败，" + error.localizedDescription
            }
        }
    }
}
