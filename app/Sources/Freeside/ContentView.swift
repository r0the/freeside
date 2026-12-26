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
            sidebar
                .navigationSplitViewColumnWidth(min: 240, ideal: 280, max: 360)
        } detail: {
            switch selection {
            case .server:
                LocalServerView()
            case .profile(let id):
                if viewModel.profiles.contains(where: { $0.id == id }) {
                    DashboardView()
                        .id(id)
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
                    if let id = viewModel.selectedProfileID {
                        selection = .profile(id)
                    }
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
                let wasSelected = selection == .profile(profile.id)
                viewModel.deleteProfile(profile.id)
                if wasSelected, let next = viewModel.selectedProfile {
                    selection = .profile(next.id)
                }
                deletingProfile = nil
            }
            Button("Abbrechen", role: .cancel) { deletingProfile = nil }
        } message: { profile in
            Text("\(profile.name) (\(profile.baseURL)) wird aus der Liste entfernt.")
        }
        .onChange(of: selection) { _, newValue in
            if case .profile(let id) = newValue {
                viewModel.selectProfile(id)
            }
        }
    }

    private var sidebar: some View {
        VStack(spacing: 0) {
            ScrollView {
                VStack(alignment: .leading, spacing: 8) {
                    sidebarHeader("Server", count: nil)
                    SidebarServerRow(
                        isInstalled: localServer.isInstalled,
                        isRunning: localServer.isRunning
                    )
                    .padding(.horizontal, 10)
                    .padding(.vertical, 6)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .background(
                        selection == .server ? Color.accentColor.opacity(0.16) : Color.clear,
                        in: RoundedRectangle(cornerRadius: 10, style: .continuous)
                    )
                    .contentShape(RoundedRectangle(cornerRadius: 10, style: .continuous))
                    .onTapGesture { selection = .server }

                    sidebarHeader("Profile", count: viewModel.profiles.count)
                        .padding(.top, 6)

                    ForEach(viewModel.profiles) { profile in
                        SidebarProfileRow(
                            profile: profile,
                            isSelected: selection == .profile(profile.id),
                            isOnline: viewModel.selectedProfileID == profile.id
                                && viewModel.connectionState == .online,
                            onDelete: { deletingProfile = profile }
                        )
                        .padding(.horizontal, 10)
                        .padding(.vertical, 6)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .background(
                            selection == .profile(profile.id) ? Color.accentColor.opacity(0.16) : Color.clear,
                            in: RoundedRectangle(cornerRadius: 10, style: .continuous)
                        )
                        .contentShape(RoundedRectangle(cornerRadius: 10, style: .continuous))
                        .onTapGesture { selection = .profile(profile.id) }
                        .contextMenu {
                            Button("Löschen", systemImage: "trash", role: .destructive) {
                                deletingProfile = profile
                            }
                        }
                    }
                }
                .padding(.horizontal, 12)
                .padding(.vertical, 8)
                .frame(maxWidth: .infinity, alignment: .leading)
            }
            .scrollIndicators(.hidden)

            Divider()
            Button {
                showingAddProfile = true
            } label: {
                Label("Profil hinzufügen", systemImage: "plus")
                    .font(.callout.weight(.medium))
                    .frame(maxWidth: .infinity)
                    .padding(.vertical, 6)
            }
            .buttonStyle(.glass)
            .accessibilityLabel("Profil hinzufügen")
            .padding(10)
        }
        .navigationTitle("Freeside")
    }

    private func sidebarHeader(_ title: String, count: Int?) -> some View {
        HStack {
            Text(title)
                .font(.caption.weight(.semibold))
                .foregroundStyle(.secondary)
                .textCase(.uppercase)
                .kerning(0.4)
            Spacer()
            if let count {
                Text("\(count)")
                    .font(.caption2.monospacedDigit())
                    .foregroundStyle(.tertiary)
            }
        }
        .padding(.horizontal, 4)
    }
}

private struct SidebarIcon: View {
    let systemImage: String
    let tint: Color

    var body: some View {
        Image(systemName: systemImage)
            .font(.system(size: 13, weight: .semibold))
            .foregroundStyle(tint)
            .frame(width: 30, height: 30)
            .background(tint.opacity(0.14), in: RoundedRectangle(cornerRadius: 8, style: .continuous))
    }
}

private struct SidebarServerRow: View {
    let isInstalled: Bool
    let isRunning: Bool

    private var subtitle: String {
        if isRunning { return "Gestartet" }
        return isInstalled ? "Gestoppt" : "Nicht installiert"
    }

    private var statusColor: Color {
        if isRunning { return .green }
        return isInstalled ? .orange : .secondary
    }

    var body: some View {
        HStack(spacing: 10) {
            SidebarIcon(systemImage: "server.rack", tint: .indigo)
            VStack(alignment: .leading, spacing: 1) {
                Text("Lokaler Server")
                    .font(.callout.weight(.medium))
                    .lineLimit(1)
                Text(subtitle)
                    .font(.caption2)
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
            }
            Spacer(minLength: 4)
            Circle()
                .fill(statusColor)
                .frame(width: 7, height: 7)
                .accessibilityLabel(subtitle)
        }
        .padding(.vertical, 2)
        .contentShape(Rectangle())
    }
}

private struct SidebarProfileRow: View {
    let profile: ServerProfile
    let isSelected: Bool
    let isOnline: Bool
    let onDelete: () -> Void
    @State private var isHovering = false

    private var tint: Color {
        profile.kind == .local ? .blue : .purple
    }

    private var icon: String {
        profile.kind == .local ? "desktopcomputer" : "globe"
    }

    var body: some View {
        HStack(spacing: 10) {
            SidebarIcon(systemImage: icon, tint: tint)
            VStack(alignment: .leading, spacing: 1) {
                Text(profile.name)
                    .font(.callout.weight(.medium))
                    .lineLimit(1)
                Text(profile.baseURL)
                    .font(.caption2.monospaced())
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
                    .truncationMode(.middle)
            }
            Spacer(minLength: 4)
            if isOnline {
                Circle()
                    .fill(.green)
                    .frame(width: 7, height: 7)
                    .accessibilityLabel("Verbunden")
            }
            if isHovering || isSelected {
                Button(action: onDelete) {
                    Image(systemName: "trash")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                        .frame(width: 22, height: 22)
                        .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .help("Profil löschen")
                .accessibilityLabel("\(profile.name) löschen")
                .transition(.opacity)
            }
        }
        .padding(.vertical, 2)
        .contentShape(Rectangle())
        .onHover { hovering in
            withAnimation(.easeInOut(duration: 0.12)) {
                isHovering = hovering
            }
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
