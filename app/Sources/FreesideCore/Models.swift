import Foundation

/// A server the app can talk to: the local instance on this machine, or a
/// remote one (WireGuard / DynDNS). Local profiles get full control in
/// later phases; remote profiles start read-only.
public enum ProfileKind: String, Codable, Sendable {
    case local
    case remote
}

public struct ServerProfile: Codable, Identifiable, Hashable, Sendable {
    public var id: UUID
    public var name: String
    public var baseURL: String
    public var kind: ProfileKind

    public init(id: UUID = UUID(), name: String, baseURL: String, kind: ProfileKind) {
        self.id = id
        self.name = name
        self.baseURL = baseURL
        self.kind = kind
    }

    public static var localDefault: ServerProfile {
        ServerProfile(name: "Lokal", baseURL: "http://127.0.0.1:8000", kind: .local)
    }

    /// The base URL without trailing slashes, or `nil` when it is not a
    /// valid http/https URL with a host.
    public var normalizedBaseURL: String? {
        guard var components = URLComponents(string: baseURL),
              let scheme = components.scheme?.lowercased(),
              scheme == "http" || scheme == "https",
              let host = components.host, !host.isEmpty
        else { return nil }
        var path = components.path
        while path.hasSuffix("/") { path.removeLast() }
        components.path = path
        components.query = nil
        components.fragment = nil
        return components.url?.absoluteString
    }
}

public struct HealthResponse: Decodable, Sendable {
    public var status: String
    public var proxy: String?
    public var version: String
    public var ready: Bool?

    enum CodingKeys: String, CodingKey {
        case status, proxy, version, ready
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        status = try c.decodeIfPresent(String.self, forKey: .status) ?? ""
        proxy = try c.decodeIfPresent(String.self, forKey: .proxy)
        version = try c.decodeIfPresent(String.self, forKey: .version) ?? ""
        ready = try c.decodeIfPresent(Bool.self, forKey: .ready)
    }
}

public struct Availability: Decodable, Sendable {
    public var state: String?
    public var localAvailable: Bool?

    enum CodingKeys: String, CodingKey {
        case state, localAvailable
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        state = try c.decodeIfPresent(String.self, forKey: .state)
        localAvailable = try c.decodeIfPresent(Bool.self, forKey: .localAvailable)
    }
}

public struct StatusModel: Decodable, Sendable {
    public var name: String
    public var id: String?
    public var state: String?
    public var current: Bool?
    public var active: Bool?
    public var isDefault: Bool?
    public var availability: Availability?

    public var identifier: String { id ?? name }

    enum CodingKeys: String, CodingKey {
        case name, id, state, current, active, availability
        case isDefault = "default"
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        name = try c.decodeIfPresent(String.self, forKey: .name) ?? ""
        id = try c.decodeIfPresent(String.self, forKey: .id)
        state = try c.decodeIfPresent(String.self, forKey: .state)
        current = try c.decodeIfPresent(Bool.self, forKey: .current)
        active = try c.decodeIfPresent(Bool.self, forKey: .active)
        isDefault = try c.decodeIfPresent(Bool.self, forKey: .isDefault)
        availability = try c.decodeIfPresent(Availability.self, forKey: .availability)
    }
}

public struct Totals: Decodable, Sendable {
    public var requests: Int?

    enum CodingKeys: String, CodingKey { case requests }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        requests = try c.decodeIfPresent(Int.self, forKey: .requests)
    }
}

public struct RangeTotals: Decodable, Sendable {
    public var totals: Totals?

    enum CodingKeys: String, CodingKey { case totals }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        totals = try c.decodeIfPresent(Totals.self, forKey: .totals)
    }
}

public struct StatsSummary: Decodable, Sendable {
    public var session: RangeTotals?
    public var overall: RangeTotals?

    enum CodingKeys: String, CodingKey { case session, overall }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        session = try c.decodeIfPresent(RangeTotals.self, forKey: .session)
        overall = try c.decodeIfPresent(RangeTotals.self, forKey: .overall)
    }
}

public struct ProxyStatus: Decodable, Sendable {
    public var version: String?
    public var phase: String?
    public var currentModel: String?
    public var defaultModel: String?
    public var pid: Int?
    public var activeRequests: Int?
    public var queuedRequests: Int?
    public var uptimeMs: UInt64?
    public var shuttingDown: Bool?
    public var controlEnabled: Bool?
    public var models: [StatusModel]
    public var stats: StatsSummary?

    public init(
        version: String? = nil, phase: String? = nil, currentModel: String? = nil,
        defaultModel: String? = nil, pid: Int? = nil, activeRequests: Int? = nil,
        queuedRequests: Int? = nil, uptimeMs: UInt64? = nil, shuttingDown: Bool? = nil,
        controlEnabled: Bool? = nil, models: [StatusModel] = [], stats: StatsSummary? = nil
    ) {
        self.version = version
        self.phase = phase
        self.currentModel = currentModel
        self.defaultModel = defaultModel
        self.pid = pid
        self.activeRequests = activeRequests
        self.queuedRequests = queuedRequests
        self.uptimeMs = uptimeMs
        self.shuttingDown = shuttingDown
        self.controlEnabled = controlEnabled
        self.models = models
        self.stats = stats
    }

    enum CodingKeys: String, CodingKey {
        case version, phase, currentModel, defaultModel, pid
        case activeRequests, queuedRequests, uptimeMs, shuttingDown
        case controlEnabled, models, stats
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        version = try c.decodeIfPresent(String.self, forKey: .version)
        phase = try c.decodeIfPresent(String.self, forKey: .phase)
        currentModel = try c.decodeIfPresent(String.self, forKey: .currentModel)
        defaultModel = try c.decodeIfPresent(String.self, forKey: .defaultModel)
        pid = try c.decodeIfPresent(Int.self, forKey: .pid)
        activeRequests = try c.decodeIfPresent(Int.self, forKey: .activeRequests)
        queuedRequests = try c.decodeIfPresent(Int.self, forKey: .queuedRequests)
        uptimeMs = try c.decodeIfPresent(UInt64.self, forKey: .uptimeMs)
        shuttingDown = try c.decodeIfPresent(Bool.self, forKey: .shuttingDown)
        controlEnabled = try c.decodeIfPresent(Bool.self, forKey: .controlEnabled)
        models = try c.decodeIfPresent([StatusModel].self, forKey: .models) ?? []
        stats = try c.decodeIfPresent(StatsSummary.self, forKey: .stats)
    }
}

public struct ServerStatus: Decodable, Sendable {
    public var proxy: ProxyStatus

    enum CodingKeys: String, CodingKey { case proxy }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        proxy = try c.decodeIfPresent(ProxyStatus.self, forKey: .proxy)
            ?? ProxyStatus(version: nil, phase: nil, currentModel: nil, defaultModel: nil,
                           pid: nil, activeRequests: nil, queuedRequests: nil, uptimeMs: nil,
                           shuttingDown: nil, controlEnabled: nil, models: [], stats: nil)
    }
}

public enum ConnectionState: String, Sendable {
    case offline
    case online
}

public enum FreesideError: Error, LocalizedError, Sendable {
    case invalidURL(String)
    case unreachable(String)
    case httpStatus(Int)
    case decoding(String)

    public var errorDescription: String? {
        switch self {
        case .invalidURL(let url): return "Ungültige Server-URL: \(url)"
        case .unreachable(let detail): return "Server nicht erreichbar: \(detail)"
        case .httpStatus(let code): return "Server antwortete mit HTTP \(code)"
        case .decoding(let detail): return "Antwort nicht lesbar: \(detail)"
        }
    }
}

public func formatUptime(_ milliseconds: UInt64?) -> String {
    guard let ms = milliseconds else { return "–" }
    let totalSeconds = Int(ms / 1000)
    let days = totalSeconds / 86_400
    let hours = (totalSeconds % 86_400) / 3_600
    let minutes = (totalSeconds % 3_600) / 60
    let seconds = totalSeconds % 60
    if days > 0 { return "\(days) d \(hours) h" }
    if hours > 0 { return "\(hours) h \(minutes) min" }
    if minutes > 0 { return "\(minutes) min \(seconds) s" }
    return "\(seconds) s"
}
