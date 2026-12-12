import KtrlrCore
import SwiftUI

@main
struct KtrlrApp: App {
    var body: some Scene {
        WindowGroup {
            RootTabs()
        }
    }
}

struct RootTabs: View {
    var body: some View {
        TabView {
            Tab("Needs you", systemImage: "exclamationmark.bubble") {
                EmptyScreen(title: "Needs you")
            }
            Tab("Sessions", systemImage: "terminal") {
                EmptyScreen(title: "Sessions")
            }
            Tab("Machines", systemImage: "server.rack") {
                EmptyScreen(title: "Machines")
            }
            Tab("Settings", systemImage: "gearshape") {
                SettingsScreen()
            }
        }
    }
}

struct EmptyScreen: View {
    let title: String

    var body: some View {
        NavigationStack {
            Color.clear
                .navigationTitle(title)
                .navigationBarTitleDisplayMode(.large)
        }
    }
}

struct SettingsScreen: View {
    var body: some View {
        NavigationStack {
            List {
                LabeledContent("Core", value: version())
            }
            .navigationTitle("Settings")
            .navigationBarTitleDisplayMode(.large)
        }
    }
}
