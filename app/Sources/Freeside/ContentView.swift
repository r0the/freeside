import FreesideCore
import SwiftUI

enum SidebarSelection: Hashable {
    case server
    case profile(UUID)
}

struct ContentView: View {
    @EnvironmentObject private var viewModel: AppViewModel
    @EnvironmentObject private var localServer: LocalServerViewModel
    @State private var selection: SidebarSelection? = .server
    @State private var showingAddProfile = false
    @State private var deletingProfile: ServerProfile?

    var body: some View {
        NavigationSplitView {
            List(selection: $selection) {
                Section("Server") {
                    Label("Lokaler Server", systemImage: "server.rack")
                        .tag(SidebarSelection.server)
                }
                Section("Profile") {
                    ForEach(viewModel.profiles) { profile in
                        VStack(alignment: .leading) {
                            Text(profile.name)
                            Text(profile.baseURL)
                                .font(.caption)
                                .foregroundStyle(.secondary)
                        }
                        .tag(SidebarSelection.profile(profile.id))
                        .contextMenu {
                            Button("Löschen", role: .destructive) { deletingProfile = profile }
                        }
                    }
                }
            }
            .navigationTitle("Freeside")
            .toolbar {
                ToolbarItem {
                    Button {
                        showingAddProfile = true
                    } label: {
                        Image(systemName: "plus")
                    }
                    .accessibilityLabel("Profil hinzufügen")
                }
            }
        } detail: {
            switch selection {
            case .server:
                LocalServerView()
            case .profile(let id):
                if let profile = viewModel.profiles.first(where: { $0.id == id }) {
                    DashboardView()
                        .onAppear { viewModel.selectProfile(profile.id) }
                } else {
                    ContentUnavailableView("Profil nicht gefunden", systemImage: "questionmark.circle")
                }
            case nil:
                ContentUnavailableView("Wähle einen Eintrag", systemImage: "sidebar.left")
            }
        }
        .sheet(isPresented: $showingAddProfile) {
            AddProfileView { name, baseURL, kind in
                if viewModel.addProfile(name: name, baseURL: baseURL, kind: kind) {
                    showingAddProfile = false
                }
            }
        }
        .alert(
            "Profil löschen?",
            isPresented: Binding(
                get: { deletingProfile != nil },
                set: { if !$0 { deletingProfile = nil } }
            ),
            presenting: deletingProfile
        ) { profile in
            Button("Löschen", role: .destructive) {
                viewModel.deleteProfile(profile.id)
                deletingProfile = nil
            }
            Button("Abbrechen", role: .cancel) { deletingProfile = nil }
        } message: { profile in
            Text("\(profile.name) (\(profile.baseURL)) wird aus der Liste entfernt.")
        }
    }
}

struct DashboardView: View {
    @EnvironmentObject private var viewModel: AppViewModel

    var body: some View {
        ScrollView {
            GlassEffectContainer(spacing: 16) {
                VStack(alignment: .leading, spacing: 16) {
                    header
                    if let error = viewModel.errorMessage, viewModel.status == nil {
                        Label(error, systemImage: "exclamationmark.triangle")
                            .foregroundStyle(.orange)
                            .padding(10)
                            .frame(maxWidth: .infinity, alignment: .leading)
                            .glassEffect(.regular, in: RoundedRectangle(cornerRadius: 12, style: .continuous))
                    }
                    if let proxy = viewModel.status?.proxy {
                        overview(proxy)
                        models(proxy)
                        stats(proxy)
                    } else {
                        ContentUnavailableView(
                            "Server nicht erreichbar",
                            systemImage: "wifi.slash",
                            description: Text(viewModel.errorMessage ?? "Warte auf die erste Abfrage …")
                        )
                    }
                }
            }
            .padding()
        }
        .navigationTitle(viewModel.selectedProfile?.name ?? "Freeside")
    }

    private var header: some View {
        HStack {
            Circle()
                .fill(viewModel.connectionState == .online ? .green : .gray)
                .frame(width: 10, height: 10)
            Text(viewModel.connectionState == .online ? "Verbunden" : "Getrennt")
            Spacer()
            if let version = viewModel.health?.version {
                Text("Server v\(version)").foregroundStyle(.secondary)
            }
            Button("Aktualisieren") {
                Task { await viewModel.refresh() }
            }
            .buttonStyle(.glass)
            .disabled(viewModel.isRefreshing)
        }
    }

    private func overview(_ proxy: ProxyStatus) -> some View {
        VStack(alignment: .leading, spacing: 6) {
            Text("Übersicht").font(.headline)
            LabeledContent("Phase", value: proxy.phase ?? "–")
            LabeledContent("Aktives Modell", value: proxy.currentModel ?? "–")
            LabeledContent("Standardmodell", value: proxy.defaultModel ?? "–")
            LabeledContent("Laufzeit", value: formatUptime(proxy.uptimeMs))
            LabeledContent("Anfragen", value: "\(proxy.activeRequests ?? 0) aktiv · \(proxy.queuedRequests ?? 0) in Warteschlange")
            if let pid = proxy.pid {
                LabeledContent("PID", value: "\(pid)")
            }
        }
        .padding()
        .glassEffect(.regular, in: RoundedRectangle(cornerRadius: 12, style: .continuous))
    }

    private func models(_ proxy: ProxyStatus) -> some View {
        VStack(alignment: .leading, spacing: 6) {
            Text("Modelle").font(.headline)
            if proxy.models.isEmpty {
                Text("Keine Modelle konfiguriert.").foregroundStyle(.secondary)
            }
            ForEach(proxy.models, id: \.identifier) { model in
                HStack {
                    Text(model.name)
                    Spacer()
                    if model.current == true {
                        Label("aktiv", systemImage: "checkmark.circle.fill")
                            .foregroundStyle(.green)
                    }
                    if model.isDefault == true {
                        Text("Standard").foregroundStyle(.secondary)
                    }
                    Text(model.state ?? "–")
                        .foregroundStyle(.secondary)
                    Text(availabilityText(model))
                        .foregroundStyle(.secondary)
                }
            }
        }
        .padding()
        .glassEffect(.regular, in: RoundedRectangle(cornerRadius: 12, style: .continuous))
    }

    private func availabilityText(_ model: StatusModel) -> String {
        guard let available = model.availability?.localAvailable else { return "" }
        return available ? "lokal verfügbar" : "nicht heruntergeladen"
    }

    private func stats(_ proxy: ProxyStatus) -> some View {
        VStack(alignment: .leading, spacing: 6) {
            Text("Statistik").font(.headline)
            LabeledContent("Session", value: requestCount(proxy.stats?.session))
            LabeledContent("Gesamt", value: requestCount(proxy.stats?.overall))
        }
        .padding()
        .glassEffect(.regular, in: RoundedRectangle(cornerRadius: 12, style: .continuous))
    }

    private func requestCount(_ range: RangeTotals?) -> String {
        guard let count = range?.totals?.requests else { return "–" }
        return "\(count) Anfragen"
    }
}

struct AddProfileView: View {
    @Environment(\.dismiss) private var dismiss
    @State private var name = ""
    @State private var baseURL = ""
    @State private var kind: ProfileKind = .remote
    let onAdd: (String, String, ProfileKind) -> Void

    var body: some View {
        Form {
            TextField("Name", text: $name)
            TextField("Basis-URL", text: $baseURL)
                .textFieldStyle(.roundedBorder)
                .autocorrectionDisabled()
            Picker("Typ", selection: $kind) {
                Text("Lokal").tag(ProfileKind.local)
                Text("Remote").tag(ProfileKind.remote)
            }
            Text("Beispiel lokal: http://127.0.0.1:8000 · Remote: http://10.77.0.1:8080")
                .font(.caption)
                .foregroundStyle(.secondary)
        }
        .padding()
        .frame(width: 420)
        .navigationTitle("Server hinzufügen")
        .toolbar {
            ToolbarItem(placement: .confirmationAction) {
                Button("Hinzufügen") { onAdd(name, baseURL, kind) }
                    .disabled(name.isEmpty || baseURL.isEmpty)
            }
            ToolbarItem(placement: .cancellationAction) {
                Button("Abbrechen") { dismiss() }
            }
        }
    }
}
