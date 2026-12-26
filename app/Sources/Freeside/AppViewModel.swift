import Combine
import Foundation
import FreesideCore

@MainActor
final class AppViewModel: ObservableObject {
    @Published var profiles: [ServerProfile]
    @Published var selectedProfileID: UUID?
    @Published var health: HealthResponse?
    @Published var status: ServerStatus?
    @Published var errorMessage: String?
    @Published var isRefreshing = false
    @Published var statusUpdatedAt: Date?
    @Published var statsRange: String = "session"
    @Published var splashLines: [SplashLogLine] = []
    @Published var splashDroppedLines = 0

    let localServer = LocalServerViewModel()
    private let client = FreesideClient()
    private let storeURL: URL
    private var pollTask: Task<Void, Never>?
    private var logInstanceId: Int?
    private var logLastSeq: Int64 = 0

    init(storeURL: URL = ProfileStore.defaultFileURL) {
        self.storeURL = storeURL
        let loaded = (try? ProfileStore.load(from: storeURL)) ?? [.localDefault]
        profiles = loaded
        selectedProfileID = loaded.first?.id
        startPolling()
    }

    var selectedProfile: ServerProfile? {
        profiles.first { $0.id == selectedProfileID }
    }

    var connectionState: ConnectionState {
        status != nil || health != nil ? .online : .offline
    }

    var currentModelName: String? { status?.proxy.currentModel }

    private var apiRange: String {
        statsRange == "session" ? "all" : statsRange
    }

    func selectProfile(_ id: UUID) {
        selectedProfileID = id
        health = nil
        status = nil
        errorMessage = nil
        statsRange = "session"
        resetLog()
        startPolling()
    }

    func selectRange(_ range: String) {
        statsRange = range
        Task { await refresh() }
    }

    func startPolling() {
        pollTask?.cancel()
        pollTask = Task { [weak self] in
            guard let self else { return }
            while !Task.isCancelled {
                await self.refresh()
                await self.refreshLog()
                try? await Task.sleep(nanoseconds: 2_000_000_000)
            }
        }
    }

    func refresh() async {
        guard let profile = selectedProfile else { return }
        let profileID = profile.id
        isRefreshing = true
        defer {
            if selectedProfileID == profileID { isRefreshing = false }
        }
        do {
            let nextHealth = try await client.health(for: profile)
            let nextStatus = try await client.status(for: profile, range: apiRange)
            // Discard responses that arrive after the user switched profiles.
            guard selectedProfileID == profileID, !Task.isCancelled else { return }
            health = nextHealth
            status = nextStatus
            statusUpdatedAt = Date()
            errorMessage = nil
            if let instance = nextStatus.splashLog?.instanceId, instance != logInstanceId {
                resetLog()
            }
        } catch {
            guard selectedProfileID == profileID, !Task.isCancelled else { return }
            status = nil
            errorMessage = error.localizedDescription
        }
    }

    private func resetLog() {
        logInstanceId = nil
        logLastSeq = 0
        splashLines = []
        splashDroppedLines = 0
    }

    func refreshLog() async {
        guard let profile = selectedProfile, status != nil else { return }
        let profileID = profile.id
        do {
            for _ in 0..<60 {
                let page = try await client.splashLog(for: profile, after: logLastSeq)
                guard selectedProfileID == profileID, !Task.isCancelled else { return }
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
                    let maxLines = 5000
                    if splashLines.count > maxLines {
                        let overflow = splashLines.count - maxLines
                        splashLines.removeFirst(overflow)
                        splashDroppedLines += overflow
                    }
                    logLastSeq = page.nextAfter ?? logLastSeq
                }
                if let dropped = page.droppedLines, dropped > 0 {
                    splashDroppedLines = max(splashDroppedLines, dropped)
                }
                if page.hasMore != true { break }
            }
        } catch {
            // Log fetching is best effort; status errors are reported in refresh().
        }
    }

    @discardableResult
    func addProfile(name: String, baseURL: String, kind: ProfileKind) -> Bool {
        let trimmedName = name.trimmingCharacters(in: .whitespacesAndNewlines)
        let trimmedURL = baseURL.trimmingCharacters(in: .whitespacesAndNewlines)
        let profile = ServerProfile(name: trimmedName, baseURL: trimmedURL, kind: kind)
        guard !trimmedName.isEmpty, profile.normalizedBaseURL != nil else { return false }
        profiles.append(profile)
        persist()
        selectProfile(profile.id)
        return true
    }

    func deleteProfile(_ id: UUID) {
        profiles.removeAll { $0.id == id }
        if profiles.isEmpty { profiles = [.localDefault] }
        persist()
        if selectedProfileID == id, let next = profiles.first {
            selectProfile(next.id)
        }
    }

    private func persist() {
        try? ProfileStore.save(profiles, to: storeURL)
    }
}
