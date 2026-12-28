import KtrlrCore
import SwiftUI

@main
struct KtrlrApp: App {
    @UIApplicationDelegateAdaptor(PushDelegate.self) private var pushDelegate
    @State private var push: PushCenter
    @State private var store: HubStore
    @State private var devices: DeviceManager
    @State private var navigation: AppNavigation
    @State private var memory = TrunkMemory()
    @State private var banners = BannerCenter()
    @State private var pictures = CardPictures()
    @State private var feedActions = FeedActions()
    @State private var lock: AppLock
    @Environment(\.scenePhase) private var scenePhase

    init() {
        #if DEBUG
        DebugPush.start()
        #endif
        let deviceStore = DeviceStore(url: Self.devicesFile())
        let lock = AppLock.standard { deviceStore.mayHoldDevices }
        let keyAuthentication = lock.keyAuthentication
        let devices = DeviceManager(store: deviceStore, makeKeys: { try KeyStore(authentication: keyAuthentication) })
        lock.attachToSystem()
        _lock = State(initialValue: lock)
        let store = HubStore(factory: Self.pokeFactory)
        devices.attachActive(to: store)
        lock.onKeyReady = { store.keyReady() }
        let navigation = AppNavigation()
        let push = PushCenter(store: store, navigation: navigation, system: SystemPush(), relay: PushRelayClient(), environment: .current)
        devices.push = push
        PushDelegate.push = push
        _navigation = State(initialValue: navigation)
        _push = State(initialValue: push)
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
            RootView()
                .environment(store)
                .environment(devices)
                .environment(navigation)
                .environment(memory)
                .environment(banners)
                .environment(pictures)
                .environment(feedActions)
                .environment(lock)
                .environment(push)
                .appearanceRoot()
                .refusesKtrlrLinks()
                .onAppear { lock.showCover() }
                .task { store.start() }
        }
        .onChange(of: scenePhase) { _, phase in
            switch phase {
            case .active: store.wake()
            case .background: store.saveCache()
            default: break
            }
        }
    }
}

struct RootView: View {
    @Environment(HubStore.self) private var store
    @Environment(AppNavigation.self) private var nav
    @Environment(BannerCenter.self) private var banners
    @Environment(DeviceManager.self) private var devices
    @Environment(AppLock.self) private var lock
    @Environment(TrunkMemory.self) private var memory
    @Environment(PushCenter.self) private var push
    @Environment(FeedActions.self) private var feedActions
    @Environment(\.scenePhase) private var scenePhase

    private var pushScene: PushScene {
        PushScene(
            active: scenePhase == .active, device: devices.pushDevice?.id, hasHubs: devices.store.mayHoldDevices, demo: devices.isDemo,
            live: store.isLive, snapshots: store.pushedSnapshots, unread: store.unreadChanges, locked: lock.enabled && lock.isLocked && devices.store.mayHoldDevices,
            unreachable: store.connectIssue != nil || store.link == .reconnecting)
    }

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
        VStack(spacing: 0) {
            if devices.isDemo {
                // Above the pages, so a banner that slides in or is swiped away passes under it.
                DemoStrip().zIndex(1)
            }
            SidebarHost {
                NavigationStack(path: $nav.path) {
                    TrunkScreen()
                        .navigationDestination(for: SessionRef.self) { BranchScreen(ref: $0).id($0.id) }
                        .navigationDestination(for: LooseTerminalRef.self) { LooseTerminalScreen(terminal: $0) }
                        .navigationDestination(for: Place.self) { place in
                            switch place {
                            case .needsYou: NeedsYouScreen()
                            case .inbox: InboxScreen()
                            case .feed(let id): FeedScreen(id: id)
                            case .card(let id): CardScreen(id: id)
                            case .settings: SettingsScreen()
                            case .machines: MachinesScreen()
                            case .routes(let device): RoutesScreen(deviceID: device)
                            case .theme(let dark): ThemePickerScreen(isDark: dark)
                            case .lockAfter: LockAfterScreen()
                            case .licences: LicencesScreen()
                            }
                        }
                }
            }
            // Going into or out of the demo starts the pages afresh, so no sheet, filter or draft crosses over.
            .id(devices.isDemo)
            .overlay(alignment: .top) {
                if !lock.isCovered { BannerHost() }
            }
        }
        .onChange(of: devices.isDemo) { _, isDemo in
            nav.showTree()
            memory.setDemo(isDemo)
            banners.reset()
            feedActions.failure = nil
        }
        .feedFailure(feedActions)
        .onOpenURL { url in
            guard let code = url.pairingCode else { return }
            devices.pairingCode = code
            devices.isAdding = true
        }
        .sheet(isPresented: $devices.isAdding) {
            AddDeviceSheet { nav.showTree() }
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
        .onChange(of: nav.path.isEmpty) { _, isEmpty in
            if !isEmpty { nav.closeSidebar() }
        }
        .onChange(of: store.link) { _, link in devices.record(link: link) }
        .onChange(of: bannerInput, initial: true) { _, input in banners.update(input) }
        .onChange(of: pushScene, initial: true) { _, scene in push.update(scene) }
    }
}
