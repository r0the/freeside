import Foundation
import Testing
@testable import FreesideCore

@Test func decodesHealthResponse() throws {
    let json = #"{"status":"ok","proxy":"freeside","version":"0.2.0","ready":true}"#.data(using: .utf8)!
    let health = try JSONDecoder().decode(HealthResponse.self, from: json)
    #expect(health.status == "ok")
    #expect(health.version == "0.2.0")
    #expect(health.ready == true)
}

@Test func decodesStatusWithModelsAndStats() throws {
    let json = """
    {
      "proxy": {
        "version": "0.2.0", "phase": "ready", "currentModel": "Model-A",
        "defaultModel": "Model-A", "pid": 4242, "activeRequests": 1,
        "queuedRequests": 0, "uptimeMs": 3723000, "controlEnabled": true,
        "models": [
          {"name": "Model-A", "id": "owner/Model-A", "state": "ready",
           "current": true, "default": true,
           "availability": {"state": "available", "localAvailable": true}},
          {"name": "Model-B", "id": "owner/Model-B", "state": "not_loaded",
           "availability": {"state": "missing", "localAvailable": false}}
        ],
        "stats": {"session": {"totals": {"requests": 7}}, "overall": {"totals": {"requests": 42}}}
      }
    }
    """.data(using: .utf8)!
    let status = try JSONDecoder().decode(ServerStatus.self, from: json)
    #expect(status.proxy.phase == "ready")
    #expect(status.proxy.currentModel == "Model-A")
    #expect(status.proxy.uptimeMs == 3_723_000)
    #expect(status.proxy.models.count == 2)
    #expect(status.proxy.models[0].isDefault == true)
    #expect(status.proxy.models[0].availability?.localAvailable == true)
    #expect(status.proxy.models[1].availability?.localAvailable == false)
    #expect(status.proxy.stats?.session?.totals?.requests == 7)
    #expect(status.proxy.stats?.overall?.totals?.requests == 42)
}

@Test func decodesSparseStatusWithoutCrashing() throws {
    let json = #"{"proxy": {"phase": "starting"}}"#.data(using: .utf8)!
    let status = try JSONDecoder().decode(ServerStatus.self, from: json)
    #expect(status.proxy.phase == "starting")
    #expect(status.proxy.models.isEmpty)
    #expect(status.proxy.currentModel == nil)
}

@Test func normalizesBaseURL() {
    let local = ServerProfile(name: "Lokal", baseURL: "http://127.0.0.1:8000/", kind: .local)
    #expect(local.normalizedBaseURL == "http://127.0.0.1:8000")
    let remote = ServerProfile(name: "WG", baseURL: "http://10.77.0.1:8080", kind: .remote)
    #expect(remote.normalizedBaseURL == "http://10.77.0.1:8080")
    let bad = ServerProfile(name: "X", baseURL: "ftp://example", kind: .remote)
    #expect(bad.normalizedBaseURL == nil)
    let noHost = ServerProfile(name: "X", baseURL: "http://", kind: .remote)
    #expect(noHost.normalizedBaseURL == nil)
}

@Test func profileStoreRoundTripAndDefaults() throws {
    let dir = FileManager.default.temporaryDirectory
        .appendingPathComponent("freeside-tests-\(UUID().uuidString)")
    let file = dir.appendingPathComponent("profiles.json")
    defer { try? FileManager.default.removeItem(at: dir) }

    // Missing file yields the local default profile (UUID is random per instance).
    let defaults = try ProfileStore.load(from: file)
    #expect(defaults.count == 1)
    #expect(defaults.first?.name == "Lokal")
    #expect(defaults.first?.baseURL == "http://127.0.0.1:8000")
    #expect(defaults.first?.kind == .local)

    let profiles = [
        ServerProfile.localDefault,
        ServerProfile(name: "Studio", baseURL: "http://10.77.0.1:8080", kind: .remote),
    ]
    try ProfileStore.save(profiles, to: file)
    #expect(try ProfileStore.load(from: file) == profiles)
}

@Test func formatsUptime() {
    #expect(formatUptime(nil) == "–")
    #expect(formatUptime(5_000) == "5 s")
    #expect(formatUptime(65_000) == "1 min 5 s")
    #expect(formatUptime(3_723_000) == "1 h 2 min")
    #expect(formatUptime(90_000_000) == "1 d 1 h")
}
