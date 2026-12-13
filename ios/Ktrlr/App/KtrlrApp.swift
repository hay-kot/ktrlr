import KtrlrCore
import SwiftUI

@main
struct KtrlrApp: App {
    @State private var store: HubStore
    @State private var devices: DeviceManager
    @State private var navigation = AppNavigation()
    @State private var banners = BannerCenter()
    @State private var lock: AppLock
    @Environment(\.scenePhase) private var scenePhase

    init() {
        let deviceStore = DeviceStore(url: Self.devicesFile())
        let lock = AppLock.standard()
        let keyAuthentication = lock.keyAuthentication
        let devices = DeviceManager(store: deviceStore, makeKeys: { try KeyStore(authentication: keyAuthentication) })
        lock.attachToSystem()
        _lock = State(initialValue: lock)
        let store = HubStore(factory: Self.pokeFactory)
        devices.attachActive(to: store)
        _devices = State(initialValue: devices)
        _store = State(initialValue: store)
    }

    /// The debug poke bridge, which wins over a saved device. Release builds have none.
    private static var pokeFactory: HubStore.Factory {
        #if DEBUG
        if let factory = Poke.factory { return factory }
        #endif
        return { _ in nil }
    }

    private static func devicesFile() -> URL {
        #if DEBUG
        DebugDevices.prepare() ?? DeviceStore.standardURL
        #else
        DeviceStore.standardURL
        #endif
    }

    var body: some Scene {
        WindowGroup {
            RootTabs()
                .environment(store)
                .environment(devices)
                .environment(navigation)
                .environment(banners)
                .environment(lock)
                .appearanceRoot()
                .onAppear { lock.showCover() }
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
    @Environment(DeviceManager.self) private var devices
    @Environment(AppLock.self) private var lock

    private var bannerInput: BannerInput {
        BannerInput(hasLiveData: store.pushedSnapshots > 0, items: store.bannerItems, sessions: store.bannerSessions, location: nav.location)
    }

    private var changedKeyShown: Binding<Bool> {
        Binding {
            store.changedHostKey != nil && !devices.changedKeyDismissed
        } set: { shown in
            if !shown { devices.changedKeyDismissed = true }
        }
    }

    var body: some View {
        @Bindable var nav = nav
        @Bindable var devices = devices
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
        .onOpenURL { url in
            guard url.scheme == "ktrlr", url.host() == "pair" else { return }
            devices.pairingCode = url.absoluteString
            devices.isAdding = true
        }
        .sheet(isPresented: $devices.isAdding) {
            AddDeviceSheet { nav.selection = .sessions }
        }
        .sheet(isPresented: changedKeyShown) {
            if let changed = store.changedHostKey, let device = devices.store.active {
                ChangedKeySheet(name: device.name, pinned: changed.pinned, offered: changed.offered) {
                    devices.remove(device, from: store)
                } cancel: {
                    devices.changedKeyDismissed = true
                }
            }
        }
        .onChange(of: store.link) { _, link in devices.record(link: link) }
        .overlay(alignment: .top) {
            if !lock.isCovered { BannerHost() }
        }
        .onChange(of: bannerInput, initial: true) { _, input in banners.update(input) }
    }
}
