import Foundation

public enum AppMetadata {
    public static let fallbackVersion = "0.3.1"
    public static let githubRepoURL = URL(string: "https://github.com/CakeAL/mi-connect-lite")!
    public static let githubReleasesURL = URL(string: "https://github.com/CakeAL/mi-connect-lite/releases")!
    public static let latestReleaseAPIURL = URL(
        string: "https://api.github.com/repos/CakeAL/mi-connect-lite/releases/latest"
    )!

    public static var currentVersion: String {
        let raw = Bundle.main.infoDictionary?["CFBundleShortVersionString"] as? String
        let trimmed = raw?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
        return trimmed.isEmpty ? fallbackVersion : trimmed
    }
}

public struct GitHubRelease: Decodable, Sendable, Equatable {
    public let tagName: String
    public let name: String?
    public let htmlUrl: String
    public let publishedAt: String?

    enum CodingKeys: String, CodingKey {
        case tagName = "tag_name"
        case name
        case htmlUrl = "html_url"
        case publishedAt = "published_at"
    }
}

public enum UpdateCheckState: Equatable, Sendable {
    case idle
    case checking
    case upToDate(currentVersion: String, latestTag: String?)
    case updateAvailable(release: RustCore.ReleaseInfoPayload)
    case downloading(version: String, downloadedBytes: UInt64, totalBytes: UInt64, autoApply: Bool)
    case verifying(version: String, autoApply: Bool)
    case extracting(version: String, autoApply: Bool)
    case readyToInstall(version: String, releaseURL: URL, autoApply: Bool)
    case applying(version: String)
    case restarting(version: String)
    case failed(message: String, releaseURL: URL?)

    public var isBusy: Bool {
        switch self {
        case .checking, .downloading, .verifying, .extracting, .applying, .restarting:
            return true
        case .idle, .upToDate, .updateAvailable, .readyToInstall, .failed:
            return false
        }
    }
}

public func compareSemanticVersions(_ lhs: String, _ rhs: String) -> ComparisonResult {
    RustCore.compareVersions(lhs, rhs)
}

public enum UpdateChecker {
    public static func formatBytes(_ bytes: UInt64) -> String {
        let value = Double(bytes)
        let mb = 1024.0 * 1024.0
        let kb = 1024.0
        if value >= mb {
            return String(format: "%.1f MB", value / mb)
        }
        if value >= kb {
            return String(format: "%.0f KB", value / kb)
        }
        return "\(bytes) B"
    }

    public static func mapSnapshot(
        _ snapshot: RustCore.UpdateTaskSnapshotPayload,
        currentVersion: String = AppMetadata.currentVersion
    ) -> UpdateCheckState {
        switch snapshot.phase {
        case "idle":
            return .idle
        case "checking":
            return .checking
        case "up_to_date":
            return .upToDate(currentVersion: currentVersion, latestTag: snapshot.latestTag)
        case "available":
            if let release = snapshot.release {
                return .updateAvailable(release: release)
            }
            let fallback = RustCore.ReleaseInfoPayload(
                tag: snapshot.version ?? "",
                htmlUrl: snapshot.releaseUrl ?? AppMetadata.githubReleasesURL.absoluteString
            )
            return .updateAvailable(release: fallback)
        case "downloading":
            return .downloading(
                version: snapshot.version ?? "",
                downloadedBytes: snapshot.downloadedBytes ?? 0,
                totalBytes: snapshot.totalBytes ?? 0,
                autoApply: snapshot.autoApply ?? false
            )
        case "verifying":
            return .verifying(
                version: snapshot.version ?? "",
                autoApply: snapshot.autoApply ?? false
            )
        case "extracting":
            return .extracting(
                version: snapshot.version ?? "",
                autoApply: snapshot.autoApply ?? false
            )
        case "ready_to_install":
            let url = snapshot.releaseUrl.flatMap(URL.init(string:)) ?? AppMetadata.githubReleasesURL
            return .readyToInstall(
                version: snapshot.version ?? "",
                releaseURL: url,
                autoApply: snapshot.autoApply ?? false
            )
        case "applying":
            return .applying(version: snapshot.version ?? "")
        case "restarting":
            return .restarting(version: snapshot.version ?? "")
        case "failed":
            let url = snapshot.releaseUrl.flatMap(URL.init(string:))
            return .failed(message: snapshot.message ?? "更新失败", releaseURL: url)
        default:
            return .idle
        }
    }

    public static func checkLatestRelease(
        currentVersion: String = AppMetadata.currentVersion
    ) async -> UpdateCheckState {
        await Task.detached(priority: .utility) {
            do {
                let evaluated = try RustCore.checkLatestRelease(currentVersion: currentVersion)
                switch evaluated.state {
                case "update_available":
                    if let release = evaluated.release {
                        return UpdateCheckState.updateAvailable(release: release)
                    }
                    let fallback = RustCore.ReleaseInfoPayload(
                        tag: evaluated.latestVersion ?? "",
                        name: evaluated.title,
                        htmlUrl: evaluated.releaseUrl ?? AppMetadata.githubReleasesURL.absoluteString
                    )
                    return .updateAvailable(release: fallback)
                case "up_to_date":
                    return .upToDate(currentVersion: currentVersion, latestTag: evaluated.latestTag)
                default:
                    return .failed(message: evaluated.message ?? "检查更新失败", releaseURL: nil)
                }
            } catch {
                return .failed(message: "无法连接 GitHub：\(error.localizedDescription)", releaseURL: nil)
            }
        }.value
    }
}
