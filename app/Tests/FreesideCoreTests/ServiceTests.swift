import Foundation
import Testing
@testable import FreesideCore

@Test func parsesServiceStatusLoaded() {
    let status = ServiceStatus.parse(
        "Configuration: /Users/x/.config/freeside/config.json\n" +
        "Plist:         /Users/x/Library/LaunchAgents/dev.freeside.plist\n" +
        "Plist exists:  yes\n" +
        "Loaded:        yes (pid 4242)\nStatus:        running\n")
    #expect(status.loaded == true)
    #expect(status.pid == 4242)
    #expect(status.plistPath == "/Users/x/Library/LaunchAgents/dev.freeside.plist")
    #expect(status.plistExists == true)
}

@Test func parsesServiceStatusNotLoaded() {
    let status = ServiceStatus.parse(
        "Plist:         /Users/x/Library/LaunchAgents/dev.freeside.plist\n" +
        "Plist exists:  no\n" +
        "Loaded:        no\nStatus:        not running\n")
    #expect(status.loaded == false)
    #expect(status.pid == nil)
    #expect(status.plistExists == false)
}

@Test func parsesLegacyStatusWithoutExistsLine() {
    let status = ServiceStatus.parse("Loaded:        yes (pid 99)\nStatus:        running\n")
    #expect(status.plistExists == true)
    let unloaded = ServiceStatus.parse("Loaded:        no\nStatus:        not running\n")
    #expect(unloaded.plistExists == false)
}

@Test func resolvesFirstExecutableCandidate() throws {
    let dir = FileManager.default.temporaryDirectory
        .appendingPathComponent("freeside-bin-\(UUID().uuidString)")
    try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
    defer { try? FileManager.default.removeItem(at: dir) }
    let missing = dir.appendingPathComponent("missing")
    let real = dir.appendingPathComponent("freeside")
    try Data().write(to: real)
    try FileManager.default.setAttributes([.posixPermissions: 0o755], ofItemAtPath: real.path)
    #expect(FreesideBinary.resolve(candidates: [missing, real])?.url == real)
    #expect(FreesideBinary.resolve(candidates: [missing]) == nil)
}

@Test func ensuresConfigWithoutOverwriting() throws {
    let dir = FileManager.default.temporaryDirectory
        .appendingPathComponent("freeside-config-\(UUID().uuidString)")
    let template = dir.appendingPathComponent("template.json")
    let destination = dir.appendingPathComponent("nested/config.json")
    try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
    try Data("{\"splash\":{}}".utf8).write(to: template)
    defer { try? FileManager.default.removeItem(at: dir) }

    #expect(try ConfigInstaller.ensureConfig(template: template, destination: destination) == true)
    #expect(try String(contentsOf: destination, encoding: .utf8) == "{\"splash\":{}}")

    try Data("{\"changed\":true}".utf8).write(to: destination)
    #expect(try ConfigInstaller.ensureConfig(template: template, destination: destination) == false)
    #expect(try String(contentsOf: destination, encoding: .utf8) == "{\"changed\":true}")
}

@Test func decodesDoctorReport() throws {
    let json = """
    {"status":"problems","version":"0.2.0","configPath":"/tmp/config.json",
     "listen":{"host":"127.0.0.1","port":8000},
     "checks":[{"name":"splash-binary","ok":false,"detail":"not found"},
               {"name":"local-port","ok":true,"detail":"Port 8000: free"}],
     "problems":["not found"]}
    """.data(using: .utf8)!
    let report = try JSONDecoder().decode(DoctorReport.self, from: json)
    #expect(report.hasProblems == true)
    #expect(report.listen?.port == 8000)
    #expect(report.checks.count == 2)
    #expect(report.checks[1].ok == true)
}
