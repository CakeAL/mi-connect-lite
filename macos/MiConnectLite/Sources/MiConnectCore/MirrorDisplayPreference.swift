import Foundation

/// Cross-platform standalone application window display scale preset.
/// Raw values match `mc_core::mirror::AppDisplayScale` across the Rust C ABI.
public enum MirrorAppDisplayScale: String, CaseIterable, Codable, Sendable {
    /// Tablet-like density (280 dpi) at 2× pixel scale.
    case tablet = "tablet"
    /// Denser tablet layout (240 dpi) at 2.4× pixel scale.
    case compact = "compact"
    /// High-resolution compatibility mode (280 dpi, up to 3× / 3048 px) for ROMs that ignore custom DPI.
    case highRes = "high_res"
    /// Phone-native density (0, letting the phone decide) at 2× pixel scale.
    case native = "native"

    public var title: String {
        switch self {
        case .tablet: return "平板（默认 · 280 dpi）"
        case .compact: return "紧凑（240 dpi · 2.4×）"
        case .highRes: return "高分兼容（3× · 最高 3048px）"
        case .native: return "手机原生（系统默认 DPI）"
        }
    }

    public var shortLabel: String {
        switch self {
        case .tablet: return "平板"
        case .compact: return "紧凑"
        case .highRes: return "高分 3×"
        case .native: return "手机原生"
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
public enum MirrorAppDisplayPreference {
    static let key = "mcl.mirrorAppDisplayScale"

    public static func scale(in defaults: UserDefaults = .standard) -> MirrorAppDisplayScale {
        guard let raw = defaults.string(forKey: key),
              let parsed = MirrorAppDisplayScale(rawValue: raw)
        else {
            return .tablet
        }
        return parsed
    }

    public static func setScale(_ scale: MirrorAppDisplayScale, in defaults: UserDefaults = .standard) {
        defaults.set(scale.rawValue, forKey: key)
    }
}
