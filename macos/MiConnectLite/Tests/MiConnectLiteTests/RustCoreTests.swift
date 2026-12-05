import AppKit
import Foundation
import Testing
@testable import MiConnectCore

@Test
func rustCoreAccountStatusAndServiceLifecycle() throws {
    let account = try RustCore.accountStatus()
    #expect(!account.accountPath.isEmpty)
    #expect(!account.certPath.isEmpty)

    let inbox = FileManager.default.temporaryDirectory
        .appendingPathComponent("mcl-swift-test-\(UUID().uuidString)")
    defer { try? FileManager.default.removeItem(at: inbox) }

    let config = ServiceConfig(
        deviceName: "Swift Test Mac",
        inboxDir: inbox.path,
        autoAccept: true,
        clipboardEnabled: true,
        externalClipboard: true,
        useAccount: false,
        port: 0
    )
    let service = try ManagedNativeService(config: config)
    let status = try service.status()
    #expect(status.running)
    #expect(status.listenPort > 0)
    try service.pushClipboardText("hello MiConnectLite")

    let events = try service.pollEvents()
    let hasServerStarted = events.contains { event in
        if case .serverStarted = event {
            return true
        }
        return false
    }
    #expect(hasServerStarted)
    service.stop()
}

@Test
func expandsDroppedFilesAndSkipsHiddenEntries() throws {
    let root = FileManager.default.temporaryDirectory
        .appendingPathComponent("mcl-drop-expand-\(UUID().uuidString)")
    let nested = root.appendingPathComponent("photos")
    try FileManager.default.createDirectory(at: nested, withIntermediateDirectories: true)
    defer { try? FileManager.default.removeItem(at: root) }

    let f1 = root.appendingPathComponent("note.txt")
    let f2 = nested.appendingPathComponent("pic.jpg")
    let dsStore = root.appendingPathComponent(".DS_Store")
    try Data("hi".utf8).write(to: f1)
    try Data("jpg".utf8).write(to: f2)
    try Data("junk".utf8).write(to: dsStore)

    let expanded = expandDroppedFileURLs([root, f1])
    let names = Set(expanded.map(\.lastPathComponent))
    #expect(names == ["note.txt", "pic.jpg"])
    #expect(expanded.count == 2)
}

@Test
func mergeDiscoveredPeersKeepsRecentPeersAndPrunesExpired() {
    let now = Date()
    let stalePeer = DiscoveredPeer(
        did: "11112222",
        name: "Old Phone",
        ip: "192.168.1.50",
        port: 35000,
        uidHashHex: "0000",
        sameAccount: false
    )
    let activePeer = DiscoveredPeer(
        did: "9160C327",
        name: "Xiaomi 16",
        ip: "192.168.1.2",
        port: 38911,
        uidHashHex: "AF5F",
        sameAccount: true
    )
    var lastSeen: [String: Date] = [
        stalePeer.did: now.addingTimeInterval(-600),
        activePeer.did: now.addingTimeInterval(-10),
    ]

    // An empty discovery poll should keep the still-fresh Xiaomi 16 and prune only the expired peer.
    let merged = mergeDiscoveredPeers(
        existing: [stalePeer, activePeer],
        lastSeen: &lastSeen,
        discovered: [],
        now: now,
        ttl: 300
    )
    #expect(merged == [activePeer])
    #expect(lastSeen[stalePeer.did] == nil)
}

@Test
func menuBarTemplateIconHasExpectedSizeAndTemplateFlag() {
    let online = AppIconFactory.menuBarTemplateImage(running: true, transferring: false)
    #expect(online.isTemplate)
    #expect(online.size == NSSize(width: 18, height: 18))
    #expect(!online.representations.isEmpty)

    let sending = AppIconFactory.menuBarTemplateImage(running: true, transferring: true)
    #expect(sending.isTemplate)
    #expect(sending.size == NSSize(width: 18, height: 18))
}

@Test
func semanticVersionComparisonHandlesPrefixesAndMultiDigitNumbers() {
    #expect(compareSemanticVersions("0.1.0", "v0.1.0") == .orderedSame)
    #expect(compareSemanticVersions("v0.2.0", "0.1.0") == .orderedDescending)
    #expect(compareSemanticVersions("v0.10.0", "v0.2.0") == .orderedDescending)
    #expect(compareSemanticVersions("0.1.0", "0.1.1") == .orderedAscending)
    #expect(compareSemanticVersions("v0.1.1-beta.1", "0.1.0") == .orderedDescending)
}

@Test
func githubReleaseDecodesTagAndUrl() throws {
    let sample = """
    {
      "tag_name": "v0.2.0",
      "name": "MiConnectLite 0.2.0",
      "html_url": "https://github.com/CakeAL/mi-connect-lite/releases/tag/v0.2.0",
      "published_at": "2026-12-05T12:00:00Z"
    }
    """
    let release = try JSONDecoder().decode(GitHubRelease.self, from: Data(sample.utf8))
    #expect(release.tagName == "v0.2.0")
    #expect(release.name == "MiConnectLite 0.2.0")
    #expect(release.htmlUrl == "https://github.com/CakeAL/mi-connect-lite/releases/tag/v0.2.0")
}

@Test
func appMetadataDefaultsToVersion010() {
    #expect(AppMetadata.fallbackVersion == "0.1.0")
    #expect(AppMetadata.currentVersion == "0.1.0")
    #expect(AppMetadata.githubRepoURL.absoluteString == "https://github.com/CakeAL/mi-connect-lite")
}
