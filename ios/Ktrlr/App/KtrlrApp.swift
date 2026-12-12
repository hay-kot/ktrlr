import KtrlrCore
import SwiftUI

@main
struct KtrlrApp: App {
    @State private var store = HubStore(factory: KtrlrApp.hubFactory)
    @State private var navigation = AppNavigation()
    @State private var banners = BannerCenter()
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
                .environment(navigation)
                .environment(banners)
                .task { store.start() }
        }
        .onChange(of: scenePhase) { _, phase in
            if phase == .active {
                store.wake()
            }
        }
    }
}

struct RootTabs: View {
    @Environment(HubStore.self) private var store
    @Environment(AppNavigation.self) private var nav
    @Environment(BannerCenter.self) private var banners

    private var bannerInput: BannerInput {
        BannerInput(hasLiveData: store.pushedSnapshots > 0, items: store.bannerItems, sessions: store.bannerSessions, location: nav.location)
    }

    var body: some View {
        @Bindable var nav = nav
        TabView(selection: $nav.selection) {
            Tab("Needs you", systemImage: "exclamationmark.bubble", value: AppTab.needsYou) {
                NeedsYouTab()
            }
            .badge(store.needsYouCount)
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
            if store.hasHub { nav.selection = .sessions }
        }
        .overlay(alignment: .top) { BannerHost() }
        .onChange(of: bannerInput, initial: true) { _, input in banners.update(input) }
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
