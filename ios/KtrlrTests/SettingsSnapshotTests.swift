import KtrlrCore
import SwiftUI
import XCTest

@testable import Ktrlr

/// Draws Settings and its pages, Machines, and every content of Add a device in dark, light and at a large text size. A view that cannot
/// draw fails its test; the pictures are written only when SETTINGS_SNAPSHOTS names a folder (pass it as TEST_RUNNER_SETTINGS_SNAPSHOTS).
@MainActor
final class SettingsSnapshotTests: XCTestCase {
    private struct Look {
        let name: String
        let theme: Theme
        var type = DynamicTypeSize.large
    }

    private let looks = [Look(name: "dark", theme: .hive), Look(name: "light", theme: .hiveLight), Look(name: "large", theme: .hive, type: .accessibility2)]
    private let codeKey = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOMqqnkVzrm0SdG6UOoqKLsabgH5C9okWi0dh2l9GKJl"
    private var service = ""
    private var keys: KeyStore!

    override func setUp() async throws {
        service = "app.ktrlr.ios.tests.\(UUID().uuidString)"
        keys = try KeyStore(service: service, comment: "demo iphone", useSecureEnclave: false)
    }

    override func tearDown() async throws {
        KeyStore.delete(service: service)
    }

    private let studio = Device(
            name: "Studio", user: "sam",
            routes: [
                DeviceRoute(name: "Home", host: "192.0.2.10", rule: .onWifi(["Maple"])),
                DeviceRoute(name: "Away", host: "studio.example.net", rule: .anyOtherNetwork),
            ], pinnedHostKey: "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOMqqnkVzrm0SdG6UOoqKLsabgH5C9okWi0dh2l9GKJl", kex: "mlkem768x25519-sha256", postQuantum: true)

    private var threeMachines: Snapshot {
        var attic = machine("attic", link: "offline")
        attic.error = "ssh: connect to host attic port 22: No route to host"
        attic.version = "0.1.318"
        attic.lastSeenMs = 1_797_000_000_000
        var forge = machine("forge")
        forge.version = "0.1.324"
        var hub = machine("local")
        hub.version = "0.1.324"
        let sessions = [session("local/s-1", name: "Pantry search"), session("forge/s-1", name: "Nightly sync", machine: "forge"), session("attic/s-1", name: "OCR backfill", machine: "attic", stale: true)]
        return Snapshot(asOfMs: 1, sessions: sessions, machines: [hub, forge, attic], looseTerminals: [], workspaces: [], needsYou: [])
    }

    private func liveStore() async -> HubStore {
        let hub = FakeHub()
        let store = hub.makeStore()
        hub.listener?.onSnapshot(snapshot: threeMachines)
        hub.listener?.onLink(link: .connected(kex: "mlkem768x25519-sha256", postQuantum: true))
        await flush()
        return store
    }

    private func shoot(_ name: String, _ look: Look, _ store: HubStore, device: Device? = nil, push: PushCenter? = nil, settle: TimeInterval = 0, _ view: some View) throws {
        let defaults = try XCTUnwrap(UserDefaults(suiteName: "settings-snapshots"))
        defaults.removePersistentDomain(forName: "settings-snapshots")
        let deviceStore = DeviceStore(url: FileManager.default.temporaryDirectory.appendingPathComponent("settings-\(UUID().uuidString).json"))
        if let device { deviceStore.add(device) }
        let keys = try XCTUnwrap(keys)
        let devices = DeviceManager(store: deviceStore, makeKeys: { keys })
        let styled = NavigationStack { view }
            .environment(store).environment(AppNavigation()).environment(devices).environment(TrunkMemory(defaults: defaults))
            .environment(AppLock(enabled: false, hasSavedHub: { true }, defaults: defaults))
            .environment(push)
            .environment(\.theme, look.theme).dynamicTypeSize(look.type).tint(look.theme.color("accent"))
        let drawn = draw(styled, in: CGSize(width: 402, height: 874), fitted: false, settle: settle, style: look.theme.isLight ? .light : .dark, folder: "SETTINGS_SNAPSHOTS", name: "\(name)-\(look.name)")
        XCTAssertEqual(drawn.size.width, 402)
    }

    func testSettingsAndItsPagesDraw() async throws {
        let store = await liveStore()
        for look in looks {
            try shoot("settings", look, store, device: studio, SettingsScreen())
            try shoot("settings-no-hub", look, HubStore { _ in nil }, SettingsScreen())
            try shoot("machines", look, store, device: studio, MachinesScreen())
            try shoot("routes", look, store, device: studio, RoutesScreen(deviceID: studio.id))
            try shoot("theme", look, store, ThemePickerScreen(isDark: true))
            try shoot("lock-after", look, store, LockAfterScreen())
            try shoot("about", look, store, VStack(spacing: 0) { List { AboutSection() }.themedList() })
            try shoot("licences", look, store, LicencesScreen())
            try shoot("licence", look, store, LicenceText(licence: try XCTUnwrap(Licence.bundled.first { $0.name.hasPrefix("russh ") })))
            try shoot("key", look, store, DeviceKeyScreen())
        }
    }

    func testTheRouteEditorAndTheRemoveSheetDraw() async throws {
        let store = await liveStore()
        for look in looks {
            try shoot("route-editor", look, store, RouteEditor(draft: RouteDraft(studio.routes[0]), isNew: false, remove: {}, canRemove: true) { _ in })
            try shoot("route-new", look, store, RouteEditor(draft: RouteDraft(), isNew: true) { _ in })
            try shoot("remove-hub", look, store,
                ActionSheet(title: "Remove Studio?", name: "", cancelIdentifier: "c", primary: SheetPrimary(title: "Remove", isDanger: true, identifier: "p") {}, dismiss: {}) {
                    Text("This iPhone forgets the hub and its host key. The key stays in the hub's authorized_keys until you delete it there.")
                })
        }
    }

    func testTheTreeWithoutAHubSaysWhatAHubIs() async throws {
        for look in looks {
            try shoot("no-hub", look, HubStore { _ in nil }, TrunkScreen())
        }
    }

    private func model(_ outcomes: [ConnectOutcome] = []) -> AddDeviceModel {
        let probe = FakeProbe(outcomes)
        return AddDeviceModel(keys: keys, makeProbe: { _ in probe }, commit: { _ in })
    }

    private func typed(_ outcomes: [ConnectOutcome] = []) -> AddDeviceModel {
        let model = model(outcomes)
        model.name = "Studio"
        model.user = "sam"
        model.host = "studio.example.net"
        model.show(.form)
        return model
    }

    func testEveryContentOfAddADeviceDraws() async throws {
        let store = HubStore { _ in nil }
        let offered = HostKey(algorithm: "ssh-ed25519", openssh: codeKey, sha256: "SHA256:9qXv4T0mDemoKeyOnly7Yw2LrB8uPzN5cE1sKfHaJtRg")
        let trust = typed([.hostKeyUnknown(hostKey: offered, kex: "mlkem768x25519-sha256", postQuantum: true)])
        await trust.connect()
        XCTAssertEqual(trust.screen, .trust(.init(hostKey: offered, kex: "mlkem768x25519-sha256", postQuantum: true)))
        let refused = typed([.keyRefused(publicKeyLine: "x")])
        await refused.connect()
        XCTAssertEqual(refused.screen, .key)
        let failed = typed([.unreachable(step: .tcp, message: "connection refused")])
        await failed.connect()
        let changed = typed([.hostKeyChanged(pinned: "ssh-ed25519 AAAA", offered: offered)])
        await changed.connect()
        let code = model()
        code.apply(code: encodePairing(pairing: Pairing(name: "Studio", user: "sam", host: "studio.example.net", port: 22, hostKey: codeKey, routes: [])), from: .scanned)
        guard case .code = code.screen else { return XCTFail("\(code.screen)") }
        let link = model()
        link.apply(code: encodePairing(pairing: Pairing(name: "Studio", user: "sam", host: "studio.example.net", port: 22, hostKey: codeKey, routes: [])), from: .link)
        let second = typed()
        second.addSecondAddress()
        let badCode = model()
        badCode.apply(code: "ktrlr://pair#nothing", from: .scanned)
        XCTAssertNotNil(badCode.codeError)
        for look in looks {
            try shoot("add-ways", look, store, AddDeviceFlow(model: model()) { _ in })
            try shoot("add-ways-bad-code", look, store, AddDeviceFlow(model: badCode) { _ in })
            try shoot("add-form", look, store, AddDeviceFlow(model: typed()) { _ in })
            try shoot("add-form-two", look, store, AddDeviceFlow(model: second) { _ in })
            try shoot("add-form-failed", look, store, AddDeviceFlow(model: failed) { _ in })
            try shoot("add-code", look, store, AddDeviceFlow(model: code) { _ in })
            try shoot("add-link", look, store, AddDeviceFlow(model: link) { _ in })
            try shoot("add-trust", look, store, AddDeviceFlow(model: trust) { _ in })
            try shoot("add-key", look, store, AddDeviceFlow(model: refused) { _ in })
            try shoot("add-changed", look, store, AddDeviceFlow(model: changed) { _ in })
            try shoot("changed-key", look, store, ChangedKeySheet(name: "Studio", pinned: "ssh-ed25519 AAAA", offered: offered, remove: {}, cancel: {}))
        }
    }

    /// A center in the state the name says, over a live hub with one question.
    private func notifications(_ state: String) async throws -> (PushCenter, HubStore) {
        let hub = FakeHub()
        let store = hub.makeStore()
        var asked = threeMachines
        asked.needsYou = [NeedsYouItem(id: "a", source: .permission, machine: "local", session: "local/s-1", title: "Pantry search", repo: "acme/api", terminal: nil, agent: "claude", question: "Run the tests?",
            options: [NeedsYouOption(label: "Allow", detail: nil, answer: .permission(session: "local/s-1", agent: "claude", request: "r", allow: true))], header: nil, multi: false, other: false, atMs: Int64(Date().timeIntervalSince1970 * 1000) - 120_000)]
        hub.listener?.onSnapshot(snapshot: asked)
        hub.listener?.onLink(link: .connected(kex: "mlkem768x25519-sha256", postQuantum: true))
        await flush()
        let system = FakePushSystem()
        let relay = FakeRelay()
        let defaults = try XCTUnwrap(UserDefaults(suiteName: "push-snapshots-\(state)"))
        defaults.removePersistentDomain(forName: "push-snapshots-\(state)")
        if state == "ask" || state == "denied" { system.status = .notDetermined }
        if state == "denied" { system.status = .denied }
        if state == "problem" { relay.error = .unreachable }
        if state == "old" { hub.pushError = .Failed(kind: PushCenter.unsupported, message: "") }
        let center = PushCenter(store: store, navigation: AppNavigation(), system: system, relay: relay, keys: PushKeyStore(service: service), defaults: defaults, environment: .sandbox)
        system.center = center
        center.update(PushScene(active: true, device: studio.id, hasHubs: true, live: true, snapshots: 1))
        await center.settle()
        if state == "on" || state == "problem" {
            await center.turnOn()
            await center.settle()
        }
        return (center, store)
    }

    func testNotificationsAndTheirOfferDraw() async throws {
        for state in ["off", "on", "denied", "problem", "old", "ask"] {
            let (push, store) = try await notifications(state)
            for look in looks {
                if state == "ask" {
                    XCTAssertTrue(push.offersPermission)
                    try shoot("needs-you-offer", look, store, push: push, settle: 0.3, NeedsYouScreen())
                } else {
                    try shoot("notifications-\(state)", look, store, device: studio, push: push, SettingsScreen())
                }
            }
        }
        PushKeyStore(service: service).delete(studio.id)
    }

    func testNewSessionDrawsInLight() async throws {
        let store = await liveStore()
        try shoot("new-session", looks[1], store, settle: 0.5, NewSessionSheet { _ in })
    }
}
