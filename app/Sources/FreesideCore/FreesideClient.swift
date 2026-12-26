import Foundation

/// Thin async HTTP client for the freeside server. Read-only in this
/// phase: health and status only. Writes (switch/download) arrive with
/// the control phase and must set the `X-Freeside-Action` header.
public actor FreesideClient {
    private let session: URLSession

    public init(session: URLSession = .shared) {
        let config = session.configuration
        config.timeoutIntervalForRequest = 5
        config.timeoutIntervalForResource = 10
        self.session = URLSession(configuration: config)
    }

    public func health(for profile: ServerProfile) async throws -> HealthResponse {
        try await request(profile, path: "/health", type: HealthResponse.self)
    }

    public func status(for profile: ServerProfile, range: String? = nil) async throws -> ServerStatus {
        var path = "/status?format=json"
        if let range, !range.isEmpty {
            path += "&range=\(range.addingPercentEncoding(withAllowedCharacters: .urlQueryAllowed) ?? range)"
        }
        return try await request(profile, path: path, type: ServerStatus.self)
    }

    public func splashLog(
        for profile: ServerProfile, after: Int64, limit: Int = 5000
    ) async throws -> SplashLogPage {
        try await request(
            profile,
            path: "/v1/proxy/log?after=\(after)&limit=\(limit)",
            type: SplashLogPage.self
        )
    }

    private func request<T: Decodable>(
        _ profile: ServerProfile, path: String, type: T.Type
    ) async throws -> T {
        guard let base = profile.normalizedBaseURL,
              let url = URL(string: base + path)
        else { throw FreesideError.invalidURL(profile.baseURL) }

        let (data, response): (Data, URLResponse)
        do {
            (data, response) = try await session.data(from: url)
        } catch {
            throw FreesideError.unreachable(error.localizedDescription)
        }
        guard let http = response as? HTTPURLResponse else {
            throw FreesideError.unreachable("keine HTTP-Antwort")
        }
        guard (200..<300).contains(http.statusCode) else {
            throw FreesideError.httpStatus(http.statusCode)
        }
        do {
            return try JSONDecoder().decode(type, from: data)
        } catch {
            throw FreesideError.decoding(error.localizedDescription)
        }
    }
}
