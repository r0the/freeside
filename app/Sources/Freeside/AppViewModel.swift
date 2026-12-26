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

    let localServer = LocalServerViewModel()
    private let client = FreesideClient()
    private let storeURL: URL
    private var pollTask: Task<Void, Never>?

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

    func selectProfile(_ id: UUID) {
        selectedProfileID = id
        health = nil
        status = nil
        errorMessage = nil
        startPolling()
    }

    func startPolling() {
        pollTask?.cancel()
        pollTask = Task { [weak self] in
            guard let self else { return }
            while !Task.isCancelled {
                await self.refresh()
                try? await Task.sleep(nanoseconds: 3_000_000_000)
            }
        }
    }

    func refresh() async {
        guard let profile = selectedProfile else { return }
        isRefreshing = true
        defer { isRefreshing = false }
        do {
            health = try await client.health(for: profile)
            status = try await client.status(for: profile)
            errorMessage = nil
        } catch {
            errorMessage = error.localizedDescription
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
