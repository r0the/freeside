import Foundation

/// Tolerant JSON tree for the loosely typed parts of `/status` (upstream
/// engine metrics, stats rollups, raw samples).
public enum JSONValue: Decodable, Sendable, Equatable {
    case string(String)
    case number(Double)
    case bool(Bool)
    case object([String: JSONValue])
    case array([JSONValue])
    case null

    public init(from decoder: Decoder) throws {
        let c = try decoder.singleValueContainer()
        if c.decodeNil() {
            self = .null
        } else if let b = try? c.decode(Bool.self) {
            self = .bool(b)
        } else if let n = try? c.decode(Double.self) {
            self = .number(n)
        } else if let s = try? c.decode(String.self) {
            self = .string(s)
        } else if let a = try? c.decode([JSONValue].self) {
            self = .array(a)
        } else if let o = try? c.decode([String: JSONValue].self) {
            self = .object(o)
        } else {
            throw DecodingError.dataCorruptedError(in: c, debugDescription: "Unsupported JSON value")
        }
    }

    public subscript(key: String) -> JSONValue? {
        if case .object(let o) = self { return o[key] }
        return nil
    }

    public subscript(index: Int) -> JSONValue? {
        if case .array(let a) = self, a.indices.contains(index) { return a[index] }
        return nil
    }

    public var stringValue: String? {
        if case .string(let s) = self { return s }
        return nil
    }

    public var numberValue: Double? {
        if case .number(let n) = self { return n }
        return nil
    }

    public var intValue: Int? {
        guard let n = numberValue, n.isFinite else { return nil }
        return Int(n)
    }

    public var boolValue: Bool? {
        if case .bool(let b) = self { return b }
        return nil
    }

    public var arrayValue: [JSONValue]? {
        if case .array(let a) = self { return a }
        return nil
    }

    public var objectValue: [String: JSONValue]? {
        if case .object(let o) = self { return o }
        return nil
    }
}

public struct DownloadProgress: Decodable, Sendable {
    public var percent: Double?
    public var doneBytes: Double?
    public var totalBytes: Double?
    public var bytesPerSecond: Double?
    public var etaSeconds: Double?

    enum CodingKeys: String, CodingKey {
        case percent, doneBytes, totalBytes, bytesPerSecond, etaSeconds
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        percent = try c.decodeIfPresent(Double.self, forKey: .percent)
        doneBytes = try c.decodeIfPresent(Double.self, forKey: .doneBytes)
        totalBytes = try c.decodeIfPresent(Double.self, forKey: .totalBytes)
        bytesPerSecond = try c.decodeIfPresent(Double.self, forKey: .bytesPerSecond)
        etaSeconds = try c.decodeIfPresent(Double.self, forKey: .etaSeconds)
    }
}

public struct ActiveRequest: Decodable, Sendable {
    public var id: Int?
    public var splashRequest: Int?
    public var method: String?
    public var path: String?
    public var model: String?
    public var startedAt: String?
    public var durationMs: Double?
    public var tokensIn: Int?
    public var cachedTokens: Int?
    public var ttftMs: Double?
    public var streaming: Bool?
    public var effort: String?
    public var prefillPercent: Double?
    public var prefillStage: String?
    public var prefillContextTokens: Double?
    public var prefillEstimated: Bool?
    public var prefillTokPerSec: Double?
    public var prefillEtaMs: Double?

    public var requestNumber: String {
        if let n = splashRequest { return "#\(n)" }
        if let n = id { return "#\(n)" }
        return "–"
    }

    enum CodingKeys: String, CodingKey {
        case id, splashRequest, method, path, model, startedAt, durationMs
        case tokensIn, cachedTokens, ttftMs, streaming, effort
        case prefillPercent, prefillStage, prefillContextTokens
        case prefillEstimated, prefillTokPerSec, prefillEtaMs
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decodeIfPresent(Int.self, forKey: .id)
        splashRequest = try c.decodeIfPresent(Int.self, forKey: .splashRequest)
        method = try c.decodeIfPresent(String.self, forKey: .method)
        path = try c.decodeIfPresent(String.self, forKey: .path)
        model = try c.decodeIfPresent(String.self, forKey: .model)
        startedAt = try c.decodeIfPresent(String.self, forKey: .startedAt)
        durationMs = try c.decodeIfPresent(Double.self, forKey: .durationMs)
        tokensIn = try c.decodeIfPresent(Int.self, forKey: .tokensIn)
        cachedTokens = try c.decodeIfPresent(Int.self, forKey: .cachedTokens)
        ttftMs = try c.decodeIfPresent(Double.self, forKey: .ttftMs)
        streaming = try c.decodeIfPresent(Bool.self, forKey: .streaming)
        effort = try c.decodeIfPresent(String.self, forKey: .effort)
        prefillPercent = try c.decodeIfPresent(Double.self, forKey: .prefillPercent)
        prefillStage = try c.decodeIfPresent(String.self, forKey: .prefillStage)
        prefillContextTokens = try c.decodeIfPresent(Double.self, forKey: .prefillContextTokens)
        prefillEstimated = try c.decodeIfPresent(Bool.self, forKey: .prefillEstimated)
        prefillTokPerSec = try c.decodeIfPresent(Double.self, forKey: .prefillTokPerSec)
        prefillEtaMs = try c.decodeIfPresent(Double.self, forKey: .prefillEtaMs)
    }
}

public struct QueuedGroup: Decodable, Sendable {
    public var model: String?
    public var count: Int?
    public var oldestWaitMs: Double?

    enum CodingKeys: String, CodingKey { case model, count, oldestWaitMs }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        model = try c.decodeIfPresent(String.self, forKey: .model)
        count = try c.decodeIfPresent(Int.self, forKey: .count)
        oldestWaitMs = try c.decodeIfPresent(Double.self, forKey: .oldestWaitMs)
    }
}

public struct ModelLoading: Decodable, Sendable {
    public var stage: String?
    public var step: Double?
    public var totalSteps: Double?
    public var percent: Double?
    public var model: String?
    public var upstreamModel: String?

    enum CodingKeys: String, CodingKey { case stage, step, totalSteps, percent, model, upstreamModel }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        stage = try c.decodeIfPresent(String.self, forKey: .stage)
        step = try c.decodeIfPresent(Double.self, forKey: .step)
        totalSteps = try c.decodeIfPresent(Double.self, forKey: .totalSteps)
        percent = try c.decodeIfPresent(Double.self, forKey: .percent)
        model = try c.decodeIfPresent(String.self, forKey: .model)
        upstreamModel = try c.decodeIfPresent(String.self, forKey: .upstreamModel)
    }
}

public struct MemorySample: Decodable, Sendable {
    public var ts: String?
    public var model: String?
    public var currentBytes: Double?
    public var peakBytes: Double?
    public var allocatedBytes: Double?
    public var kvActiveBytes: Double?
    public var kvAllocatedBytes: Double?
    public var physicalMemoryBytes: Double?
    public var metadataPressure: String?
    public var splashFootprintBytes: Double?
    public var proxyRssBytes: Double?
    public var host: HostMemory?

    public var memoryPressure: String? { metadataPressure }

    enum CodingKeys: String, CodingKey {
        case ts, model, currentBytes, peakBytes, allocatedBytes
        case kvActiveBytes, kvAllocatedBytes, physicalMemoryBytes
        case splashFootprintBytes, proxyRssBytes, host
        case metadataPressure = "memoryPressure"
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        ts = try c.decodeIfPresent(String.self, forKey: .ts)
        model = try c.decodeIfPresent(String.self, forKey: .model)
        currentBytes = try c.decodeIfPresent(Double.self, forKey: .currentBytes)
        peakBytes = try c.decodeIfPresent(Double.self, forKey: .peakBytes)
        allocatedBytes = try c.decodeIfPresent(Double.self, forKey: .allocatedBytes)
        kvActiveBytes = try c.decodeIfPresent(Double.self, forKey: .kvActiveBytes)
        kvAllocatedBytes = try c.decodeIfPresent(Double.self, forKey: .kvAllocatedBytes)
        physicalMemoryBytes = try c.decodeIfPresent(Double.self, forKey: .physicalMemoryBytes)
        metadataPressure = try c.decodeIfPresent(String.self, forKey: .metadataPressure)
        splashFootprintBytes = try c.decodeIfPresent(Double.self, forKey: .splashFootprintBytes)
        proxyRssBytes = try c.decodeIfPresent(Double.self, forKey: .proxyRssBytes)
        host = try c.decodeIfPresent(HostMemory.self, forKey: .host)
    }
}

public struct HostMemory: Decodable, Sendable {
    public var freeBytes: Double?
    public var speculativeBytes: Double?
    public var wiredBytes: Double?
    public var compressedBytes: Double?
    public var fileBackedBytes: Double?

    enum CodingKeys: String, CodingKey {
        case freeBytes, speculativeBytes, wiredBytes, compressedBytes, fileBackedBytes
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        freeBytes = try c.decodeIfPresent(Double.self, forKey: .freeBytes)
        speculativeBytes = try c.decodeIfPresent(Double.self, forKey: .speculativeBytes)
        wiredBytes = try c.decodeIfPresent(Double.self, forKey: .wiredBytes)
        compressedBytes = try c.decodeIfPresent(Double.self, forKey: .compressedBytes)
        fileBackedBytes = try c.decodeIfPresent(Double.self, forKey: .fileBackedBytes)
    }
}

public struct MemoryInfo: Decodable, Sendable {
    public var intervalMs: Int?
    public var maxSamples: Int?
    public var samples: [MemorySample]

    enum CodingKeys: String, CodingKey { case intervalMs, maxSamples, samples }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        intervalMs = try c.decodeIfPresent(Int.self, forKey: .intervalMs)
        maxSamples = try c.decodeIfPresent(Int.self, forKey: .maxSamples)
        samples = try c.decodeIfPresent([MemorySample].self, forKey: .samples) ?? []
    }

    public var latest: MemorySample? { samples.last }
}

public struct ModelStartRecord: Decodable, Sendable {
    public var model: String?
    public var upstreamModel: String?
    public var startedAt: String?
    public var readyAt: String?
    public var durationMs: Double?
    public var outcome: String?
    public var error: String?

    enum CodingKeys: String, CodingKey {
        case model, upstreamModel, startedAt, readyAt, durationMs, outcome, error
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        model = try c.decodeIfPresent(String.self, forKey: .model)
        upstreamModel = try c.decodeIfPresent(String.self, forKey: .upstreamModel)
        startedAt = try c.decodeIfPresent(String.self, forKey: .startedAt)
        readyAt = try c.decodeIfPresent(String.self, forKey: .readyAt)
        durationMs = try c.decodeIfPresent(Double.self, forKey: .durationMs)
        outcome = try c.decodeIfPresent(String.self, forKey: .outcome)
        error = try c.decodeIfPresent(String.self, forKey: .error)
    }
}

public struct StatsTotals: Decodable, Sendable {
    public var requests: Int?
    public var avgDurationMs: Double?
    public var tokensIn: Double?
    public var tokensOut: Double?
    public var ttftAvgMs: Double?
    public var prefillTokPerSec: Double?
    public var decodeTokPerSec: Double?

    enum CodingKeys: String, CodingKey {
        case requests, avgDurationMs, tokensIn, tokensOut, ttftAvgMs
        case prefillTokPerSec, decodeTokPerSec
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        requests = try c.decodeIfPresent(Int.self, forKey: .requests)
        avgDurationMs = try c.decodeIfPresent(Double.self, forKey: .avgDurationMs)
        tokensIn = try c.decodeIfPresent(Double.self, forKey: .tokensIn)
        tokensOut = try c.decodeIfPresent(Double.self, forKey: .tokensOut)
        ttftAvgMs = try c.decodeIfPresent(Double.self, forKey: .ttftAvgMs)
        prefillTokPerSec = try c.decodeIfPresent(Double.self, forKey: .prefillTokPerSec)
        decodeTokPerSec = try c.decodeIfPresent(Double.self, forKey: .decodeTokPerSec)
    }
}

public struct StatsRange: Decodable, Sendable {
    public var range: String?
    public var from: String?
    public var to: String?
    public var totals: StatsTotals?
    public var byModel: [String: StatsTotals]?

    enum CodingKeys: String, CodingKey { case range, from, to, totals, byModel }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        range = try c.decodeIfPresent(String.self, forKey: .range)
        from = try c.decodeIfPresent(String.self, forKey: .from)
        to = try c.decodeIfPresent(String.self, forKey: .to)
        totals = try c.decodeIfPresent(StatsTotals.self, forKey: .totals)
        byModel = try c.decodeIfPresent([String: StatsTotals].self, forKey: .byModel)
    }
}

public struct RequestCounters: Decodable, Sendable {
    public var total: Int?
    public var finished: Int?
    public var avgDurationMs: Double?
    public var lastDurationMs: Double?
    public var lastStatusCode: Int?
    public var lastFinishedAt: String?

    enum CodingKeys: String, CodingKey {
        case total, finished, avgDurationMs, lastDurationMs, lastStatusCode, lastFinishedAt
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        total = try c.decodeIfPresent(Int.self, forKey: .total)
        finished = try c.decodeIfPresent(Int.self, forKey: .finished)
        avgDurationMs = try c.decodeIfPresent(Double.self, forKey: .avgDurationMs)
        lastDurationMs = try c.decodeIfPresent(Double.self, forKey: .lastDurationMs)
        lastStatusCode = try c.decodeIfPresent(Int.self, forKey: .lastStatusCode)
        lastFinishedAt = try c.decodeIfPresent(String.self, forKey: .lastFinishedAt)
    }
}

public struct StatsInfo: Decodable, Sendable {
    public var session: StatsRange?
    public var overall: StatsRange?
    public var byModel: [String: StatsAmount]?
    public var requests: RequestCounters?
    public var lastGeneration: LastGeneration?
    public var modelStarts: [ModelStartRecord]

    enum CodingKeys: String, CodingKey {
        case session, overall, byModel, requests, lastGeneration, modelStarts
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        session = try c.decodeIfPresent(StatsRange.self, forKey: .session)
        overall = try c.decodeIfPresent(StatsRange.self, forKey: .overall)
        byModel = try? c.decodeIfPresent([String: StatsAmount].self, forKey: .byModel)
        requests = try c.decodeIfPresent(RequestCounters.self, forKey: .requests)
        lastGeneration = try c.decodeIfPresent(LastGeneration.self, forKey: .lastGeneration)
        modelStarts = try c.decodeIfPresent([ModelStartRecord].self, forKey: .modelStarts) ?? []
    }
}

/// Entry of `proxy.byModel` (per-model lifetime counters).
public struct StatsAmount: Decodable, Sendable {
    public var total: Int?
    public var finished: Int?

    enum CodingKeys: String, CodingKey { case total, finished }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        total = try c.decodeIfPresent(Int.self, forKey: .total)
        finished = try c.decodeIfPresent(Int.self, forKey: .finished)
    }
}

public struct LastGeneration: Decodable, Sendable {
    public var durationMs: Double?
    public var ttftMs: Double?
    public var tokensPerSecond: Double?
    public var inputTokens: Int?
    public var outputTokens: Int?

    enum CodingKeys: String, CodingKey {
        case durationMs, ttftMs, tokensPerSecond, inputTokens, outputTokens
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        durationMs = try c.decodeIfPresent(Double.self, forKey: .durationMs)
        ttftMs = try c.decodeIfPresent(Double.self, forKey: .ttftMs)
        tokensPerSecond = try c.decodeIfPresent(Double.self, forKey: .tokensPerSecond)
        inputTokens = try c.decodeIfPresent(Int.self, forKey: .inputTokens)
        outputTokens = try c.decodeIfPresent(Int.self, forKey: .outputTokens)
    }
}

public struct SplashLogLine: Decodable, Sendable {
    public var seq: Int64?
    public var line: String

    enum CodingKeys: String, CodingKey { case seq, line }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        seq = try c.decodeIfPresent(Int64.self, forKey: .seq)
        line = try c.decodeIfPresent(String.self, forKey: .line) ?? ""
    }
}

public struct SplashLogPage: Decodable, Sendable {
    public var instanceId: Int?
    public var seq: Int64?
    public var nextAfter: Int64?
    public var hasMore: Bool?
    public var truncated: Bool?
    public var droppedLines: Int?
    public var lines: [SplashLogLine]

    enum CodingKeys: String, CodingKey {
        case instanceId, seq, nextAfter, hasMore, truncated, droppedLines, lines
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        instanceId = try c.decodeIfPresent(Int.self, forKey: .instanceId)
        seq = try c.decodeIfPresent(Int64.self, forKey: .seq)
        nextAfter = try c.decodeIfPresent(Int64.self, forKey: .nextAfter)
        hasMore = try c.decodeIfPresent(Bool.self, forKey: .hasMore)
        truncated = try c.decodeIfPresent(Bool.self, forKey: .truncated)
        droppedLines = try c.decodeIfPresent(Int.self, forKey: .droppedLines)
        lines = try c.decodeIfPresent([SplashLogLine].self, forKey: .lines) ?? []
    }
}

// MARK: - Formatting (mirrors src/status.html)

public func formatDuration(_ ms: Double?) -> String {
    guard let ms, ms.isFinite else { return "–" }
    let n = max(0, ms)
    if n < 1000 { return "\(Int(n.rounded())) ms" }
    if n < 60_000 { return String(format: n < 10_000 ? "%.1f s" : "%.0f s", n / 1000) }
    if n < 3_600_000 {
        let minutes = Int(n / 60_000)
        let seconds = Int(((n.truncatingRemainder(dividingBy: 60_000)) / 1000).rounded())
        return "\(minutes) min \(seconds) s"
    }
    let hours = Int(n / 3_600_000)
    let minutes = Int((n.truncatingRemainder(dividingBy: 3_600_000)) / 60_000)
    return "\(hours) h \(minutes) min"
}

public func formatBytes(_ bytes: Double?) -> String {
    guard let bytes, bytes.isFinite else { return "–" }
    let units = ["B", "KB", "MB", "GB", "TB"]
    var value = max(0, bytes)
    var i = 0
    while value >= 1000 && i < units.count - 1 {
        value /= 1000
        i += 1
    }
    let decimals = i >= 3 ? 2 : (i == 0 ? 0 : 1)
    return String(format: "%.\(decimals)f %@", value, units[i])
}

/// 1024 base with KB/MB/GB labels, like Activity Monitor / the web page.
public func formatMemoryBytes(_ bytes: Double?) -> String {
    guard let bytes, bytes.isFinite else { return "–" }
    let units = ["B", "KB", "MB", "GB", "TB"]
    var value = max(0, bytes)
    var i = 0
    while value >= 1024 && i < units.count - 1 {
        value /= 1024
        i += 1
    }
    let decimals = i >= 3 ? 2 : (i == 0 ? 0 : 1)
    return String(format: "%.\(decimals)f %@", value, units[i])
}

public func formatTokens(_ value: Double?) -> String {
    guard let value, value.isFinite else { return "–" }
    let formatter = NumberFormatter()
    formatter.numberStyle = .decimal
    formatter.groupingSeparator = ","
    formatter.locale = Locale(identifier: "en_US")
    return formatter.string(from: NSNumber(value: value)) ?? String(Int(value))
}

public func formatTokens(_ value: Int?) -> String {
    formatTokens(value.map(Double.init))
}

public func formatRate(_ value: Double?) -> String {
    guard let value, value.isFinite else { return "–" }
    return String(format: "%.1f tok/s", value)
}

public func formatPercentRatio(_ value: Double?) -> String {
    guard let value, value.isFinite else { return "–" }
    return String(format: "%.1f %%", value <= 1 ? value * 100 : value)
}

public func formatClock(_ date: Date) -> String {
    let formatter = DateFormatter()
    formatter.locale = Locale(identifier: "en_GB")
    formatter.dateFormat = "HH:mm:ss"
    return formatter.string(from: date)
}

public func formatDateTime(_ iso: String?) -> String {
    guard let iso, !iso.isEmpty else { return "–" }
    let parser = ISO8601DateFormatter()
    parser.formatOptions = [.withInternetDateTime, .withFractionalSeconds]
    let date = parser.date(from: iso) ?? ISO8601DateFormatter().date(from: iso)
    guard let date else { return iso }
    let formatter = DateFormatter()
    formatter.locale = Locale(identifier: "en_GB")
    formatter.dateStyle = .short
    formatter.timeStyle = .medium
    return formatter.string(from: date)
}

public func phaseLabel(_ phase: String?) -> String {
    switch phase {
    case "stopped": return "Stopped"
    case "starting": return "Starting"
    case "ready": return "Ready"
    case "stopping": return "Stopping"
    case "failed": return "Error"
    case .some(let other) where !other.isEmpty: return other
    default: return "Unknown"
    }
}

public func modelStateLabel(_ state: String?) -> String {
    switch state {
    case "ready": return "Loaded"
    case "starting": return "Starting"
    case "stopping": return "Stopping"
    case "failed": return "Error"
    case "not_loaded": return "Not loaded"
    case .some(let other) where !other.isEmpty: return other
    default: return "Unknown"
    }
}

public func availabilityLabel(_ state: String?) -> String {
    switch state {
    case "unknown": return "Not checked"
    case "checking": return "Checking"
    case "available": return "Available"
    case "missing": return "Not downloaded"
    case "downloading": return "Downloading"
    case "finalizing": return "Finalizing"
    case "cancelling": return "Cancelling"
    case "failed": return "Error"
    case .some(let other) where !other.isEmpty: return other
    default: return "Unknown"
    }
}

// MARK: - Memory breakdown (mirrors renderMemory in status.html)

public struct MemorySegment: Sendable, Equatable, Identifiable {
    public enum Kind: String, Sendable { case rest, splash, free, kv, proxy }
    public var kind: Kind
    public var label: String
    public var bytes: Double
    public var id: String { kind.rawValue + label }
}

public struct MemoryBreakdown: Sendable, Equatable {
    public var segments: [MemorySegment]
    public var usedBytes: Double
    public var totalBytes: Double
    public var physicalBytes: Double
    public var pressure: String?

    public var usedPercent: Double {
        totalBytes > 0 ? usedBytes / totalBytes * 100 : 0
    }

    public func segmentPercent(_ segment: MemorySegment) -> Double {
        totalBytes > 0 ? segment.bytes / totalBytes * 100 : 0
    }

    public var summary: String {
        if physicalBytes > 0 {
            return String(format: "%.1f %% used of %@", usedPercent, formatMemoryBytes(physicalBytes))
        }
        return "\(formatMemoryBytes(usedBytes)) current"
    }

    public static func summarize(_ latest: MemorySample?) -> MemoryBreakdown? {
        guard let latest else { return nil }
        let current = max(0, latest.currentBytes ?? 0)
        let kvActive = latest.kvActiveBytes
        let kvAllocated = latest.kvAllocatedBytes ?? kvActive ?? 0
        let kv = min(current, max(0, kvAllocated))
        let splashOther = max(0, current - kv)
        let proxy = max(0, latest.proxyRssBytes ?? 0)
        let physical = max(0, latest.physicalMemoryBytes ?? 0)
        let splashActual = latest.splashFootprintBytes

        var segments: [MemorySegment] = []
        let used: Double
        if let host = latest.host,
           physical > 0,
           let freeBytes = host.freeBytes, freeBytes.isFinite,
           host.wiredBytes != nil, host.wiredBytes?.isFinite == true,
           host.compressedBytes != nil, host.compressedBytes?.isFinite == true,
           host.fileBackedBytes != nil, host.fileBackedBytes?.isFinite == true,
           let splashActual, splashActual.isFinite {
            let free = min(physical, max(0, freeBytes) + max(0, host.speculativeBytes ?? 0))
            let cache = min(physical - free, max(0, host.fileBackedBytes ?? 0))
            let memoryUsed = max(0, physical - free - cache)
            let splash = min(memoryUsed, max(0, splashActual))
            let rest = max(0, memoryUsed - splash)
            used = splash + rest
            segments = [
                MemorySegment(kind: .rest, label: "Other apps & system", bytes: rest),
                MemorySegment(kind: .splash, label: "Splash", bytes: splash),
                MemorySegment(kind: .free, label: "Free", bytes: max(0, physical - memoryUsed)),
            ]
        } else {
            let totalFallback = max(physical, splashOther + kv + proxy, 1)
            used = splashOther + kv + proxy
            segments = [
                MemorySegment(kind: .splash, label: "Splash", bytes: splashOther),
                MemorySegment(kind: .kv, label: "KV cache", bytes: kv),
                MemorySegment(kind: .proxy, label: "Proxy", bytes: proxy),
                MemorySegment(kind: .free, label: "Free", bytes: max(0, totalFallback - used)),
            ]
        }
        let total = max(physical, used, 1)
        return MemoryBreakdown(
            segments: segments,
            usedBytes: used,
            totalBytes: total,
            physicalBytes: physical,
            pressure: latest.memoryPressure
        )
    }
}
