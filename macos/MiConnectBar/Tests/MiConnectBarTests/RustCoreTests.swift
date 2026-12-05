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
        clipboardEnabled: false,
        useAccount: false,
        port: 0
    )
    let service = try ManagedNativeService(config: config)
    let status = try service.status()
    #expect(status.running)
    #expect(status.listenPort > 0)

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
