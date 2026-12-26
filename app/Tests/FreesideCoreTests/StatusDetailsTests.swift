import Foundation
import Testing
@testable import FreesideCore

@Test func decodesFullStatusPayload() throws {
    let json = """
    {
      "proxy": {
        "version": "0.2.0", "phase": "ready", "currentModel": "Model-A",
        "defaultModel": "Model-A", "listen": "127.0.0.1:8000",
        "activeRequests": 2, "queuedRequests": 1, "uptimeMs": 65000,
        "active": [{
          "id": 7, "splashRequest": 12, "method": "POST",
          "path": "/v1/chat/completions", "model": "Model-A",
          "startedAt": "2026-12-26T10:00:00.000Z", "durationMs": 1500,
          "tokensIn": 1024, "cachedTokens": 512, "streaming": true,
          "effort": "low", "prefillPercent": 42.5, "prefillStage": "prefilling",
          "prefillContextTokens": 1200, "prefillEstimated": true,
          "prefillTokPerSec": 3200.5, "prefillEtaMs": 900
        }],
        "queued": [{"model": "Model-A", "count": 1, "oldestWaitMs": 2000}],
        "loading": {"stage": "warming_up", "step": 3, "totalSteps": 10},
        "models": [{
          "name": "Model-A", "id": "owner/Model-A", "upstreamId": "owner/Model-A",
          "state": "ready", "current": true, "active": true, "default": true,
          "configured": true, "lora": "~/.local/share/loras/german",
          "aliases": ["a"],
          "availability": {
            "state": "downloading", "localAvailable": false,
            "download": {"percent": 55, "doneBytes": 5e8, "totalBytes": 1e9,
                          "bytesPerSecond": 1e7, "etaSeconds": 50}
          }
        }],
        "stats": {
          "session": {"range": "session", "totals": {"requests": 5, "tokensIn": 1000, "tokensOut": 500}},
          "overall": {"range": "all", "totals": {"requests": 20}},
          "lastGeneration": {"durationMs": 4200, "ttftMs": 350, "tokensPerSecond": 42.5,
                              "inputTokens": 800, "outputTokens": 300},
          "modelStarts": [{"model": "Model-A", "startedAt": "2026-12-26T09:00:00.000Z",
                            "durationMs": 12000, "outcome": "ready"}]
        }
      },
      "upstream": {"requests": {"submitted": 10}, "metrics": {"decode_tokens_per_second": 42.5}},
      "memory": {"intervalMs": 3000, "maxSamples": 600, "samples": [{
        "ts": "2026-12-26T10:00:00.000Z", "currentBytes": 8e9, "kvAllocatedBytes": 6e9,
        "physicalMemoryBytes": 64e9, "splashFootprintBytes": 8e9,
        "memoryPressure": "normal",
        "host": {"freeBytes": 4e9, "speculativeBytes": 1e9, "wiredBytes": 20e9,
                 "compressedBytes": 3e9, "fileBackedBytes": 10e9}
      }]},
      "stats": {
        "overall": {"range": "all", "totals": {"requests": 20}},
        "modelStarts": []
      },
      "splashLog": {"instanceId": 1, "seq": 2, "nextAfter": 2, "hasMore": false,
                     "lines": [{"seq": 1, "line": "one"}, {"seq": 2, "line": "two"}]}
    }
    """.data(using: .utf8)!
    let status = try JSONDecoder().decode(ServerStatus.self, from: json)
    #expect(status.proxy.phase == "ready")
    #expect(status.proxy.listen == "127.0.0.1:8000")
    #expect(status.proxy.active.count == 1)
    #expect(status.proxy.active[0].requestNumber == "#12")
    #expect(status.proxy.active[0].tokensIn == 1024)
    #expect(status.proxy.active[0].prefillPercent == 42.5)
    #expect(status.proxy.active[0].prefillEstimated == true)
    #expect(status.proxy.queued.first?.count == 1)
    #expect(status.proxy.loading?.totalSteps == 10)
    let model = try #require(status.proxy.models.first)
    #expect(model.upstreamId == "owner/Model-A")
    #expect(model.lora?.hasSuffix("german") == true)
    #expect(model.availability?.state == "downloading")
    #expect(model.availability?.download?.percent == 55)
    #expect(model.availability?.download?.bytesPerSecond == 1e7)
    #expect(status.proxy.stats?.session?.totals?.requests == 5)
    #expect(status.proxy.stats?.overall?.totals?.requests == 20)
    #expect(status.proxy.stats?.lastGeneration?.tokensPerSecond == 42.5)
    #expect(status.proxy.stats?.modelStarts.first?.outcome == "ready")
    #expect(status.upstream?["requests"]?["submitted"]?.intValue == 10)
    #expect(status.upstream?["metrics"]?["decode_tokens_per_second"]?.numberValue == 42.5)
    #expect(status.memory?.samples.count == 1)
    #expect(status.memory?.latest?.memoryPressure == "normal")
    #expect(status.stats?.overall?.totals?.requests == 20)
    #expect(status.splashLog?.lines.map(\.line) == ["one", "two"])
    #expect(status.splashLog?.nextAfter == 2)
}

@Test func decodesSplashLogPage() throws {
    let json = #"{"instanceId":3,"seq":9,"nextAfter":4,"hasMore":true,"truncated":true,"droppedLines":2,"lines":[{"seq":4,"line":"x"}]}"#.data(using: .utf8)!
    let page = try JSONDecoder().decode(SplashLogPage.self, from: json)
    #expect(page.instanceId == 3)
    #expect(page.nextAfter == 4)
    #expect(page.hasMore == true)
    #expect(page.droppedLines == 2)
    #expect(page.lines.count == 1)
}

@Test func formatsValuesLikeWebPage() {
    #expect(formatDuration(250) == "250 ms")
    #expect(formatDuration(1500) == "1.5 s")
    #expect(formatDuration(65_000) == "1 min 5 s")
    #expect(formatDuration(3_720_000) == "1 h 2 min")
    #expect(formatDuration(nil) == "–")
    #expect(formatBytes(1_500_000) == "1.5 MB")
    #expect(formatMemoryBytes(8 * 1024 * 1024 * 1024) == "8.00 GB")
    #expect(formatTokens(1234567) == "1,234,567")
    #expect(formatRate(42.55) == "42.5 tok/s")
    #expect(phaseLabel("ready") == "Ready")
    #expect(phaseLabel(nil) == "Unknown")
    #expect(modelStateLabel("not_loaded") == "Not loaded")
    #expect(availabilityLabel("missing") == "Not downloaded")
}

@Test func memoryBreakdownUsesHostBranchWhenComplete() throws {
    let sample = try JSONDecoder().decode(MemorySample.self, from: """
    {"currentBytes": 8e9, "kvAllocatedBytes": 6e9, "physicalMemoryBytes": 64e9,
     "splashFootprintBytes": 8e9, "memoryPressure": "normal",
     "host": {"freeBytes": 10e9, "speculativeBytes": 1e9, "wiredBytes": 20e9,
              "compressedBytes": 3e9, "fileBackedBytes": 8e9}}
    """.data(using: .utf8)!)
    let breakdown = try #require(MemoryBreakdown.summarize(sample))
    // free = 10+1 = 11 GB; cache = 8 GB; used = 64-11-8 = 45 GB; splash = 8 GB; rest = 37 GB.
    #expect(breakdown.segments.map(\.kind) == [.rest, .splash, .free])
    #expect(breakdown.segments[0].bytes == 37e9)
    #expect(breakdown.segments[1].bytes == 8e9)
    #expect(breakdown.segments[2].bytes == 64e9 - 45e9)
    #expect(abs(breakdown.usedPercent - (45.0 / 64.0 * 100)) < 0.0001)
    #expect(breakdown.summary.hasPrefix("70.3 % used of 59.60 GB"))
}

@Test func memoryBreakdownFallsBackWithoutHost() throws {
    let sample = try JSONDecoder().decode(MemorySample.self, from: """
    {"currentBytes": 8e9, "kvAllocatedBytes": 6e9, "proxyRssBytes": 1e9}
    """.data(using: .utf8)!)
    let breakdown = try #require(MemoryBreakdown.summarize(sample))
    // splashOther = 2e9, kv = 6e9, proxy = 1e9, used = 9e9, free = 0 (total = max(physical, used)).
    #expect(breakdown.segments.map(\.kind) == [.splash, .kv, .proxy, .free])
    #expect(breakdown.segments[0].bytes == 2e9)
    #expect(breakdown.segments[1].bytes == 6e9)
    #expect(breakdown.segments[2].bytes == 1e9)
    #expect(breakdown.summary == "8.38 GB current")
}
