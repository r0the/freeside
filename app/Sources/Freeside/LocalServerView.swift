import FreesideCore
import SwiftUI

struct LocalServerView: View {
    @EnvironmentObject private var localServer: LocalServerViewModel

    var body: some View {
        ScrollView {
            GlassEffectContainer(spacing: 16) {
                VStack(alignment: .leading, spacing: 16) {
                    if let lastRefreshedAt = localServer.lastRefreshedAt {
                        Text("Zuletzt aktualisiert: \(lastRefreshedAt.formatted(date: .omitted, time: .standard))")
                            .font(.caption)
                            .foregroundStyle(.secondary)
                    }
                    if let message = localServer.message {
                        Label(message, systemImage: "info.circle")
                            .padding(10)
                            .frame(maxWidth: .infinity, alignment: .leading)
                            .glassEffect(.regular, in: RoundedRectangle(cornerRadius: 12, style: .continuous))
                    }
                    binaryCard
                    serviceCard
                    doctorCard
                }
            }
            .padding()
        }
        .navigationTitle("Lokaler Server")
        .task { await localServer.refresh() }
        .toolbar {
            ToolbarItem {
                Button("Aktualisieren") {
                    Task { await localServer.refresh() }
                }
                .buttonStyle(.glass)
                .disabled(localServer.isBusy)
            }
        }
    }

    private var binaryCard: some View {
        VStack(alignment: .leading, spacing: 6) {
            Text("Binary").font(.headline)
            if let binary = localServer.binary {
                LabeledContent("Pfad", value: binary.url.path)
                LabeledContent("Version", value: localServer.binaryVersion ?? "–")
            } else {
                Text("Kein freeside-Binary gefunden.")
                    .foregroundStyle(.orange)
            }
            LabeledContent("Config", value: localServer.configURL.path)
            LabeledContent("Config vorhanden", value: localServer.configExists ? "ja" : "nein")
        }
        .padding()
        .glassEffect(.regular, in: RoundedRectangle(cornerRadius: 12, style: .continuous))
    }

    private var serviceCard: some View {
        VStack(spacing: 12) {
            installationPanel
            runtimePanel
        }
    }

    private var installationPanel: some View {
        HStack(spacing: 16) {
            VStack(alignment: .leading, spacing: 4) {
                Text("Installation").font(.headline)
                statusRow(label: "Installiert", active: localServer.isInstalled)
            }
            Spacer()
            GlassEffectContainer(spacing: 8) {
                HStack(spacing: 8) {
                    glassButton(
                        "Installieren",
                        isPrimary: !localServer.isInstalled,
                        disabled: localServer.isBusy || localServer.binary == nil || localServer.isInstalled
                    ) { await localServer.install() }
                    glassButton(
                        "Deinstallieren",
                        role: .destructive,
                        disabled: localServer.isBusy || localServer.binary == nil || !localServer.isInstalled
                    ) { await localServer.uninstall() }
                }
            }
        }
        .padding(12)
        .glassEffect(.regular, in: RoundedRectangle(cornerRadius: 12, style: .continuous))
    }

    private var runtimePanel: some View {
        HStack(spacing: 16) {
            VStack(alignment: .leading, spacing: 4) {
                Text("Betrieb").font(.headline)
                statusRow(label: "Gestartet", active: localServer.isRunning)
                if let pid = localServer.serviceStatus?.pid {
                    Text("PID \(pid)").font(.caption).foregroundStyle(.secondary)
                }
            }
            Spacer()
            GlassEffectContainer(spacing: 8) {
                HStack(spacing: 8) {
                    glassButton(
                        "Starten",
                        isPrimary: localServer.isInstalled && !localServer.isRunning,
                        disabled: localServer.isBusy || localServer.binary == nil || !localServer.isInstalled || localServer.isRunning
                    ) { await localServer.start() }
                    glassButton(
                        "Neustarten",
                        disabled: localServer.isBusy || localServer.binary == nil || !localServer.isRunning
                    ) { await localServer.restart() }
                    glassButton(
                        "Beenden",
                        disabled: localServer.isBusy || localServer.binary == nil || !localServer.isRunning
                    ) { await localServer.stop() }
                }
            }
        }
        .padding(12)
        .glassEffect(.regular, in: RoundedRectangle(cornerRadius: 12, style: .continuous))
    }

    private func statusRow(label: String, active: Bool) -> some View {
        HStack(spacing: 6) {
            Circle()
                .fill(active ? .green : .gray)
                .frame(width: 8, height: 8)
            Text("\(label): \(active ? "ja" : "nein")")
                .foregroundStyle(.secondary)
        }
    }

    @ViewBuilder
    private func glassButton(
        _ title: String,
        role: ButtonRole? = nil,
        isPrimary: Bool = false,
        disabled: Bool,
        action: @escaping () async -> Void
    ) -> some View {
        let button = Button(role: role) {
            Task { await action() }
        } label: {
            Text(title)
        }
        .disabled(disabled)
        if isPrimary {
            button.buttonStyle(.glassProminent)
        } else {
            button.buttonStyle(.glass)
        }
    }

    private var doctorCard: some View {
        VStack(alignment: .leading, spacing: 6) {
            Text("Diagnose").font(.headline)
            if let report = localServer.doctorReport {
                Text(report.hasProblems ? "Probleme gefunden" : "Alles OK")
                    .foregroundStyle(report.hasProblems ? .orange : .green)
                ForEach(report.checks, id: \.name) { check in
                    HStack {
                        Image(systemName: check.ok ? "checkmark.circle.fill" : "xmark.circle.fill")
                            .foregroundStyle(check.ok ? .green : .red)
                        Text(check.detail)
                    }
                }
            } else {
                Text("Noch keine Diagnose gelaufen.").foregroundStyle(.secondary)
            }
        }
        .padding()
        .glassEffect(.regular, in: RoundedRectangle(cornerRadius: 12, style: .continuous))
    }
}
