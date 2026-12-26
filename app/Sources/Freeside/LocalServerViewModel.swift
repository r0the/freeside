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

    private var service: LocalService?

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
