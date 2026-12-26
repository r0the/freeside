import Combine
import Foundation
import FreesideCore

@MainActor
final class LocalServerViewModel: ObservableObject {
    @Published var binary: FreesideBinary?
    @Published var binaryVersion: String?
    @Published var serviceStatus: ServiceStatus?
    @Published var doctorReport: DoctorReport?
    @Published var configExists = false
    @Published var message: String?
    @Published var isBusy = false
    @Published var lastRefreshedAt: Date?

    // Live server status (same data as the web /status page).
    @Published var status: ServerStatus?
    @Published var statusError: String?
    @Published var statusUpdatedAt: Date?
    @Published var statsRange: String = "session"
    @Published var splashLines: [SplashLogLine] = []
    @Published var splashTruncated = false
    @Published var splashDroppedLines = 0

    private var service: LocalService?
    private let client = FreesideClient()
    private var logInstanceId: Int?
    private var logLastSeq: Int64 = 0

    var configURL: URL {
        FileManager.default.homeDirectoryForCurrentUser
            .appendingPathComponent(".config/freeside/config.json")
    }

    init() {
        binary = FreesideBinary.resolve()
        service = binary.map { LocalService(binary: $0) }
        configExists = FileManager.default.fileExists(atPath: configURL.path)
    }

    var isInstalled: Bool { serviceStatus?.plistExists ?? false }
    var isRunning: Bool { serviceStatus?.loaded ?? false }

    /// Base URL of the local listener, taken from the config listen
    /// address reported by `doctor` (falls back to 127.0.0.1:8000).
    var localBaseURL: String {
        if let listen = doctorReport?.listen, let port = listen.port, port > 0 {
            var host = listen.host ?? "127.0.0.1"
            if host.isEmpty || host == "0.0.0.0" { host = "127.0.0.1" }
            return "http://\(host):\(port)"
        }
        return "http://127.0.0.1:8000"
    }

    private var localProfile: ServerProfile {
        ServerProfile(name: "Lokal", baseURL: localBaseURL, kind: .local)
    }

    private var apiRange: String {
        statsRange == "session" ? "all" : statsRange
    }

    func selectRange(_ range: String) {
        statsRange = range
        Task { await refreshStatus() }
    }

    /// Polls `/status?format=json` and the Splash log until cancelled.
    func pollStatus() async {
        while !Task.isCancelled {
            await refreshStatus()
            await refreshLog()
            try? await Task.sleep(nanoseconds: 2_000_000_000)
        }
    }

    func refreshStatus() async {
        do {
            let next = try await client.status(for: localProfile, range: apiRange)
            status = next
            statusError = nil
            statusUpdatedAt = Date()
            if next.splashLog?.instanceId != logInstanceId {
                // New Splash instance: log state resets on next log poll.
                resetLog()
            }
        } catch {
            statusError = error.localizedDescription
            status = nil
        }
    }

    private func resetLog() {
        logInstanceId = nil
        logLastSeq = 0
        splashLines = []
        splashTruncated = false
        splashDroppedLines = 0
    }

    func refreshLog() async {
        guard status != nil else { return }
        do {
            for _ in 0..<60 {
                let page = try await client.splashLog(for: localProfile, after: logLastSeq)
                if let instance = page.instanceId, instance != logInstanceId {
                    resetLog()
                    logInstanceId = instance
                    continue
                }
                if let instance = page.instanceId, logInstanceId == nil {
                    logInstanceId = instance
                }
                if !page.lines.isEmpty {
                    splashLines.append(contentsOf: page.lines)
                    // Keep memory bounded: older lines are dropped.
                    let maxLines = 5000
                    if splashLines.count > maxLines {
                        let overflow = splashLines.count - maxLines
                        splashLines.removeFirst(overflow)
                        splashDroppedLines += overflow
                        splashTruncated = true
                    }
                    logLastSeq = page.nextAfter ?? logLastSeq
                }
                splashTruncated = page.truncated ?? splashTruncated
                if let dropped = page.droppedLines, dropped > 0 {
                    splashDroppedLines = max(splashDroppedLines, dropped)
                }
                if page.hasMore != true { break }
            }
        } catch {
            // Log fetching is best effort; status errors are reported separately.
        }
    }

    func refresh() async {
        isBusy = true
        defer { isBusy = false }
        guard let service else {
            message = "Kein freeside-Binary gefunden (Bundle, FREESIDE_BINARY, PATH oder target/…)."
            return
        }
        binaryVersion = try? await service.version()
        serviceStatus = try? await service.status()
        configExists = FileManager.default.fileExists(atPath: configURL.path)
        doctorReport = try? await service.doctor()
        lastRefreshedAt = Date()
        await refreshStatus()
    }

    private func perform(_ label: String, _ operation: () async throws -> String) async {
        isBusy = true
        defer { isBusy = false }
        do {
            message = try await operation()
            await refresh()
        } catch {
            message = "\(label) fehlgeschlagen: \(error.localizedDescription)"
        }
    }

    func install() async {
        // Seed the config from the bundled template first so the
        // installed service can actually start on first run.
        guard let template = templateURL() else {
            message = "Kein Config-Template gefunden – Installation abgebrochen."
            return
        }
        do {
            _ = try ConfigInstaller.ensureConfig(template: template, destination: configURL)
            configExists = true
        } catch {
            message = "Config konnte nicht angelegt werden: \(error.localizedDescription)"
            return
        }
        await perform("Installation") { try await self.service?.install(force: true) ?? "Kein Binary gefunden." }
    }

    func start() async {
        await perform("Start") { try await self.service?.start() ?? "Kein Binary gefunden." }
    }

    func stop() async {
        await perform("Stopp") { try await self.service?.stop() ?? "Kein Binary gefunden." }
    }

    func restart() async {
        await perform("Neustart") { try await self.service?.restart() ?? "Kein Binary gefunden." }
    }

    func uninstall() async {
        await perform("Deinstallation") { try await self.service?.uninstall() ?? "Kein Binary gefunden." }
    }

    private func templateURL() -> URL? {
        if let bundled = Bundle.main.url(forResource: "config.example", withExtension: "json") {
            return bundled
        }
        let cwd = URL(fileURLWithPath: FileManager.default.currentDirectoryPath)
        for relative in ["../config.example.json", "config.example.json"] {
            let candidate = cwd.appendingPathComponent(relative).standardizedFileURL
            if FileManager.default.fileExists(atPath: candidate.path) { return candidate }
        }
        return nil
    }
}
