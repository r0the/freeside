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
                    ServerStatusSections(
                        status: viewModel.status,
                        error: viewModel.errorMessage,
                        statsRange: viewModel.statsRange,
                        onSelectRange: { viewModel.selectRange($0) },
                        splashLines: viewModel.splashLines,
                        splashDroppedLines: viewModel.splashDroppedLines
                    )
                }
                .frame(maxWidth: 900, alignment: .leading)
            }
            .padding()
        }
        .navigationTitle(viewModel.selectedProfile?.name ?? "Freeside")
    }

    private var header: some View {
        HStack(spacing: 8) {
            Circle()
                .fill(viewModel.connectionState == .online ? .green : .gray)
                .frame(width: 10, height: 10)
            Text(viewModel.connectionState == .online ? "Verbunden" : "Getrennt")
            if let profile = viewModel.selectedProfile {
                Text(profile.baseURL).font(.caption.monospaced()).foregroundStyle(.secondary)
                    .lineLimit(1).truncationMode(.middle)
            }
            Spacer()
            if let updated = viewModel.statusUpdatedAt {
                Text("Aktualisiert \(formatClock(updated))").font(.caption).foregroundStyle(.secondary)
            }
            if let version = viewModel.health?.version ?? viewModel.status?.proxy.version {
                Text("v\(version)").font(.caption).foregroundStyle(.secondary)
            }
            Button("Aktualisieren") {
                Task {
                    await viewModel.refresh()
                    await viewModel.refreshLog()
                }
            }
            .buttonStyle(.glass)
            .disabled(viewModel.isRefreshing)
        }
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
