import Foundation

/// Initial local playback volume for a new desktop window, in percent.
public enum MirrorVolumePreference {
    static let key = "mcl.mirrorDesktopVolumePercent"

    public static func percent(in defaults: UserDefaults = .standard) -> Int {
        Int(min(100, max(0, defaults.double(forKey: key))).rounded())
    }
}
