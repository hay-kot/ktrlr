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

enum AppTab {
    case needsYou, sessions, machines, settings
}

struct RootTabs: View {
    @State private var selection = Self.firstTab

    /// The poke build goes straight to the terminals.
    private static var firstTab: AppTab {
        #if DEBUG
        PokeEndpoints.fromEnvironment == nil ? .needsYou : .sessions
        #else
        .needsYou
        #endif
    }

    var body: some View {
        TabView(selection: $selection) {
            Tab("Needs you", systemImage: "exclamationmark.bubble", value: AppTab.needsYou) {
                EmptyScreen(title: "Needs you")
            }
            Tab("Sessions", systemImage: "terminal", value: AppTab.sessions) {
                SessionsTab()
            }
            Tab("Machines", systemImage: "server.rack", value: AppTab.machines) {
                EmptyScreen(title: "Machines")
            }
            Tab("Settings", systemImage: "gearshape", value: AppTab.settings) {
                SettingsScreen()
            }
        }
    }
}

struct SessionsTab: View {
    var body: some View {
        #if DEBUG
        if let endpoints = PokeEndpoints.fromEnvironment {
            PokeSessionsScreen(endpoints: endpoints)
        } else {
            EmptyScreen(title: "Sessions")
        }
        #else
        EmptyScreen(title: "Sessions")
        #endif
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
