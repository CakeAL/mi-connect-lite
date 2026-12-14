import Foundation

/// Cross-platform standalone application window display scale preset.
/// Raw values match `mc_core::mirror::AppDisplayScale` across the Rust C ABI.
public enum MirrorAppDisplayScale: String, CaseIterable, Codable, Sendable {
    /// Power-saving standard mode (2×, up to 2400 px).
    case native = "native"
    /// Balanced tablet mode (3×, up to 3040 px).
    case tablet = "tablet"
    /// HD tablet mode (3.6×, up to 3840 px) — default preset.
    case compact = "compact"
    /// Ultra-compact 4K+ mode (4×, up to 4096 px).
    case highRes = "high_res"

    public static let defaultScale: Self = .compact

    public var title: String {
        switch self {
        case .native: return "省电标准（2× · 上限 2400px）"
        case .tablet: return "均衡平板（3× · 上限 3040px）"
        case .compact: return "高清平板（默认 · 3.6× · 上限 3840px）"
        case .highRes: return "超紧凑（4× · 上限 4096px）"
        }
    }

    public var shortLabel: String {
        switch self {
        case .native: return "省电标准"
        case .tablet: return "均衡平板"
        case .compact: return "高清平板"
        case .highRes: return "超紧凑"
        }
    }

    /// Steps toward smaller UI / higher information density (`⌘-`).
    public var smallerUI: Self {
        switch self {
        case .native: return .tablet
        case .tablet: return .compact
        case .compact, .highRes: return .highRes
        }
    }

    /// Steps toward larger UI / lower information density (`⌘+`).
    public var largerUI: Self {
        switch self {
        case .highRes: return .compact
        case .compact: return .tablet
        case .tablet, .native: return .native
        }
    }
}

/// Virtual display viewport computed by Rust `mc-core::mirror`.
public struct MirrorAppViewport: Equatable, Decodable, Sendable {
    public let width: UInt32
    public let height: UInt32
    public let density: UInt32
    public let scale: MirrorAppDisplayScale

    public init(width: UInt32, height: UInt32, density: UInt32, scale: MirrorAppDisplayScale) {
        self.width = width
        self.height = height
        self.density = density
        self.scale = scale
    }
}

/// Persisted display scale preference for standalone application windows.
/// Shared by `MiConnectLite` and `MiConnectMirror` within the same app bundle domain.
public enum MirrorAppDisplayPreference {
    static let key = "mcl.mirrorAppDisplayScale"

    public static func scale(in defaults: UserDefaults = .standard) -> MirrorAppDisplayScale {
        guard let raw = defaults.string(forKey: key),
              let parsed = MirrorAppDisplayScale(rawValue: raw)
        else {
            return .defaultScale
        }
        return parsed
    }

    public static func setScale(_ scale: MirrorAppDisplayScale, in defaults: UserDefaults = .standard) {
        defaults.set(scale.rawValue, forKey: key)
    }
}
