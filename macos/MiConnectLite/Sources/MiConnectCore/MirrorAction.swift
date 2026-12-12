/// Single-byte requests sent over a private pipe to the selected device's helper.
public enum MirrorAction: UInt8, CaseIterable, Sendable {
    case desktop = 1
    case application
    case handoff
    case camera

    var title: String {
        switch self {
        case .desktop: "妙享桌面"
        case .application: "独立窗口"
        case .handoff: "应用接力"
        case .camera: "手机相机"
        }
    }
}
