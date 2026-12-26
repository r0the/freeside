import FreesideCore
import SwiftUI

struct LocalServerView: View {
    @EnvironmentObject private var localServer: LocalServerViewModel

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 16) {
                if let lastRefreshedAt = localServer.lastRefreshedAt {
                    Text("Zuletzt aktualisiert: \(lastRefreshedAt.formatted(date: .omitted, time: .standard))")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
                if let message = localServer.message {
                    Label(message, systemImage: "info.circle")
                        .padding(8)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .background(.quaternary, in: RoundedRectangle(cornerRadius: 8))
                }
                binaryCard
                serviceCard
                if !localServer.isInstalled || !localServer.isRunning {
                    setupCard
                }
                doctorCard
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
        .background(.quaternary, in: RoundedRectangle(cornerRadius: 8))
    }

    private var serviceCard: some View {
        VStack(alignment: .leading, spacing: 6) {
            Text("LaunchAgent").font(.headline)
            LabeledContent("Installiert", value: localServer.isInstalled ? "ja" : "nein")
            LabeledContent("Gestartet", value: localServer.isRunning ? "ja" : "nein")
            if let pid = localServer.serviceStatus?.pid {
                LabeledContent("PID", value: "\(pid)")
            }
            HStack {
                Button("Installieren") { Task { await localServer.install() } }
                    .disabled(localServer.isBusy || localServer.binary == nil || localServer.isInstalled)
                Button("Starten") { Task { await localServer.start() } }
                    .disabled(localServer.isBusy || localServer.binary == nil || !localServer.isInstalled || localServer.isRunning)
                Button("Neustarten") { Task { await localServer.restart() } }
                    .disabled(localServer.isBusy || localServer.binary == nil || !localServer.isRunning)
                Button("Beenden") { Task { await localServer.stop() } }
                    .disabled(localServer.isBusy || localServer.binary == nil || !localServer.isRunning)
                Button("Deinstallieren", role: .destructive) { Task { await localServer.uninstall() } }
                    .disabled(localServer.isBusy || localServer.binary == nil || !localServer.isInstalled)
            }
        }
        .padding()
        .background(.quaternary, in: RoundedRectangle(cornerRadius: 8))
    }

    private var setupCard: some View {
        VStack(alignment: .leading, spacing: 6) {
            Text("Ersteinrichtung").font(.headline)
            Text("Legt die Config aus der Vorlage an, installiert den LaunchAgent und startet den Server.")
                .foregroundStyle(.secondary)
            Button("Ersteinrichtung ausführen") { Task { await localServer.runSetup() } }
                .disabled(localServer.isBusy || localServer.binary == nil)
            ForEach(localServer.setupSteps, id: \.self) { step in
                Text(step).font(.callout)
            }
        }
        .padding()
        .background(.quaternary, in: RoundedRectangle(cornerRadius: 8))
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
        .background(.quaternary, in: RoundedRectangle(cornerRadius: 8))
    }
}
