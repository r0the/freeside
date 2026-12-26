import AppKit
import FreesideCore
import SwiftUI

@main
struct FreesideApp: App {
    @StateObject private var viewModel = AppViewModel()

    var body: some Scene {
        WindowGroup("Freeside", id: "main") {
            ContentView()
                .environmentObject(viewModel)
                .environmentObject(viewModel.localServer)
        }
        MenuBarExtra {
            MenuBarContent()
                .environmentObject(viewModel)
        } label: {
            Image(systemName: viewModel.connectionState == .online ? "circle.fill" : "circle")
                .foregroundStyle(viewModel.connectionState == .online ? .green : .gray)
        }
    }
}

struct MenuBarContent: View {
    @EnvironmentObject private var viewModel: AppViewModel
    @Environment(\.openWindow) private var openWindow

    var body: some View {
        VStack(alignment: .leading) {
            if let model = viewModel.currentModelName {
                Text("Aktives Modell: \(model)")
            } else if viewModel.connectionState == .online {
                Text("Verbunden")
            } else {
                Text("Getrennt")
            }
            if let profile = viewModel.selectedProfile {
                Text(profile.name).foregroundStyle(.secondary)
            }
            Divider()
            Button("Aktualisieren") {
                Task { await viewModel.refresh() }
            }
            Button("Freeside öffnen") {
                openWindow(id: "main")
                NSApp.activate(ignoringOtherApps: true)
            }
        }
        .padding(8)
    }
}
