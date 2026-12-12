import KtrlrCore
import SwiftUI

@main
struct KtrlrApp: App {
    @State private var store = HubStore(factory: KtrlrApp.hubFactory)
    @Environment(\.scenePhase) private var scenePhase

    /// The hub the app connects to. Until Add a device exists, only the debug poke build has one.
    private static var hubFactory: HubStore.Factory {
        #if DEBUG
        if let factory = Poke.factory { return factory }
        #endif
        return { _ in nil }
    }

    var body: some Scene {
        WindowGroup {
            RootTabs()
                .environment(store)
                .task { store.start() }
        }
        .onChange(of: scenePhase) { _, phase in
            if phase == .active {
                store.wake()
            }
        }
    }
}

enum AppTab {
    case needsYou, sessions, machines, settings
}

struct RootTabs: View {
    @Environment(HubStore.self) private var store
    @State private var selection = AppTab.needsYou

    var body: some View {
        TabView(selection: $selection) {
            Tab("Needs you", systemImage: "exclamationmark.bubble", value: AppTab.needsYou) {
                EmptyScreen(title: "Needs you")
            }
            Tab("Sessions", systemImage: "terminal", value: AppTab.sessions) {
                SessionsTab()
            }
            Tab("Machines", systemImage: "server.rack", value: AppTab.machines) {
                MachinesTab()
            }
            Tab("Settings", systemImage: "gearshape", value: AppTab.settings) {
                SettingsScreen()
            }
        }
        .onAppear {
            // With a hub to look at, the app opens on its sessions.
            if store.hasHub { selection = .sessions }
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
                .linkCapsule()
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
