import Foundation

public enum AppMetadata {
    public static let fallbackVersion = "0.1.0"
    public static let githubRepoOwner = "CakeAL"
    public static let githubRepoName = "mi-connect-lite"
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
    case updateAvailable(latestVersion: String, releaseURL: URL, title: String?)
    case failed(String)
}

public func compareSemanticVersions(_ lhs: String, _ rhs: String) -> ComparisonResult {
    func parseParts(_ version: String) -> [Int] {
        var trimmed = version.trimmingCharacters(in: .whitespacesAndNewlines)
        if trimmed.hasPrefix("v") || trimmed.hasPrefix("V") {
            trimmed.removeFirst()
        }
        return trimmed.split(separator: ".").map { segment in
            let numericPrefix = segment.split(separator: "-", maxSplits: 1).first ?? segment
            return Int(numericPrefix) ?? 0
        }
    }

    let left = parseParts(lhs)
    let right = parseParts(rhs)
    let count = max(left.count, right.count)
    for idx in 0..<count {
        let l = idx < left.count ? left[idx] : 0
        let r = idx < right.count ? right[idx] : 0
        if l < r { return .orderedAscending }
        if l > r { return .orderedDescending }
    }
    return .orderedSame
}

public enum UpdateChecker {
    public static func checkLatestRelease(
        currentVersion: String = AppMetadata.currentVersion
    ) async -> UpdateCheckState {
        var request = URLRequest(url: AppMetadata.latestReleaseAPIURL)
        request.httpMethod = "GET"
        request.timeoutInterval = 10
        request.setValue("application/vnd.github+json", forHTTPHeaderField: "Accept")
        request.setValue("MiConnectLite/\(currentVersion)", forHTTPHeaderField: "User-Agent")

        let session = URLSession(configuration: .ephemeral)
        defer { session.invalidateAndCancel() }

        do {
            let (data, response) = try await session.data(for: request)
            guard let http = response as? HTTPURLResponse else {
                return .failed("GitHub 响应格式异常")
            }
            if http.statusCode == 404 {
                return .upToDate(currentVersion: currentVersion, latestTag: nil)
            }
            if http.statusCode == 403 || http.statusCode == 429 {
                return .failed("GitHub API 访问频率受限，请稍后再试或直接访问 GitHub")
            }
            guard http.statusCode == 200 else {
                return .failed("检查更新失败（HTTP \(http.statusCode)）")
            }
            let release = try JSONDecoder().decode(GitHubRelease.self, from: data)
            if compareSemanticVersions(release.tagName, currentVersion) == .orderedDescending {
                let normalized = release.tagName.trimmingCharacters(in: .whitespacesAndNewlines)
                let releaseURL = URL(string: release.htmlUrl) ?? AppMetadata.githubReleasesURL
                return .updateAvailable(
                    latestVersion: normalized,
                    releaseURL: releaseURL,
                    title: release.name
                )
            }
            return .upToDate(currentVersion: currentVersion, latestTag: release.tagName)
        } catch {
            return .failed("无法连接 GitHub：\(error.localizedDescription)")
        }
    }
}
