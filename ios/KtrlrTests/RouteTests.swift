import KtrlrCore
import XCTest

@testable import Ktrlr

@MainActor
final class RouteTests: XCTestCase {
    private var url: URL!

    override func setUp() async throws {
        url = FileManager.default.temporaryDirectory.appendingPathComponent("routes-\(UUID().uuidString)/devices.json")
    }

    override func tearDown() async throws {
        try? FileManager.default.removeItem(at: url.deletingLastPathComponent())
    }

    private func write(_ json: String) throws {
        try FileManager.default.createDirectory(at: url.deletingLastPathComponent(), withIntermediateDirectories: true)
        try Data(json.utf8).write(to: url)
    }

    // MARK: Store

    func testADeviceSavedBeforeRoutesBecomesOneRouteThatEveryNetworkUses() throws {
        try write(#"[{"id":"8D3C5C9A-6A0E-4B1B-9E43-0F2D6D0F3B11","name":"Studio","host":"studio.example.net","port":2222,"user":"demo","pinnedHostKey":"ssh-ed25519 AAAA","kex":"mlkem768x25519-sha256","postQuantum":true}]"#)
        let device = try XCTUnwrap(DeviceStore(url: url).active)
        XCTAssertEqual(device.routes.count, 1)
        XCTAssertEqual(device.routes[0].host, "studio.example.net")
        XCTAssertEqual(device.routes[0].port, 2222)
        XCTAssertEqual(device.routes[0].rule, .anyOtherNetwork, "the one address was always used, whatever the network")
        XCTAssertEqual(device.pinnedHostKey, "ssh-ed25519 AAAA")
        XCTAssertEqual(device.address, "demo@studio.example.net:2222")
    }

    func testAMigratedDeviceIsSavedInTheNewShapeAndReadsBackTheSame() throws {
        try write(#"[{"id":"8D3C5C9A-6A0E-4B1B-9E43-0F2D6D0F3B11","name":"Studio","host":"studio","user":"demo"}]"#)
        let store = DeviceStore(url: url)
        let device = try XCTUnwrap(store.active)
        store.update(device.id) { $0.pinnedHostKey = "ssh-ed25519 BBBB" }
        // JSONEncoder writes keys in no fixed order, so the file is read as JSON instead of searched as text.
        let saved = try JSONSerialization.jsonObject(with: Data(contentsOf: url)) as? [[String: Any]]
        let entry = try XCTUnwrap(saved?.first)
        XCTAssertNotNil(entry["routes"])
        XCTAssertNil(entry["host"], "no stray top-level host")
        XCTAssertNil(entry["port"], "no stray top-level port")
        XCTAssertEqual(DeviceStore(url: url).devices.first?.routes, device.routes)
    }

    func testRoutesKeepTheirOrderRulesAndOverridesThroughTheFile() {
        let routes = [
            DeviceRoute(name: "Home Wi-Fi", host: "studio.lan", rule: .onWifi(["Home", "Home 5G"])),
            DeviceRoute(name: "Tailscale", host: "studio.tail1234.ts.net", user: "tail", rule: .anyOtherNetwork),
            DeviceRoute(name: "Manual", host: "studio.example.net", port: 2200, rule: .never),
        ]
        let store = DeviceStore(url: url)
        store.add(Device(name: "Studio", user: "demo", routes: routes, pinnedHostKey: "ssh-ed25519 AAAA"))
        let reopened = DeviceStore(url: url).active
        XCTAssertEqual(reopened?.routes, routes)
        XCTAssertEqual(reopened?.pinnedHostKey, "ssh-ed25519 AAAA", "one pin for the device")
    }

    // MARK: Display

    func testARouteIsNamedByItsNameOrItsHostAndShowsItsRule() {
        XCTAssertEqual(DeviceRoute(name: "Tailscale", host: "studio.ts.net").title, "Tailscale")
        XCTAssertEqual(DeviceRoute(host: "studio.lan").title, "studio.lan")
        XCTAssertEqual(DeviceRouteRule.onWifi(["Home", "Home 5G"]).summary, "On Wi-Fi named Home, Home 5G")
        XCTAssertEqual(DeviceRouteRule.anyOtherNetwork.summary, "Automatically")
        XCTAssertEqual(DeviceRouteRule.never.summary, "Never automatically")
        let route = DeviceRoute(host: "studio.lan", port: 2200, user: "other")
        XCTAssertEqual(route.address(defaultUser: "demo"), "other@studio.lan:2200")
        XCTAssertEqual(DeviceRoute(host: "h").address(defaultUser: "demo"), "demo@h")
    }

    func testTheDeviceNamesTheAddressOfTheRouteInUse() {
        let device = Device(name: "Studio", user: "demo", routes: [DeviceRoute(host: "lan"), DeviceRoute(host: "ts")])
        XCTAssertEqual(device.address, "demo@lan")
        XCTAssertEqual(device.address(route: 1), "demo@ts")
        XCTAssertEqual(device.address(route: 9), "demo@lan")
    }

    func testTheCoreGetsTheRoutesAsTheyAre() {
        let route = DeviceRoute(host: "lan", port: 2200, user: "u", rule: .onWifi(["Home"])).core()
        XCTAssertEqual(route.host, "lan")
        XCTAssertEqual(route.port, 2200)
        XCTAssertEqual(route.user, "u")
        XCTAssertEqual(route.rule, .onWifi(ssids: ["Home"]))
        XCTAssertEqual(DeviceRoute(host: "x", rule: .never).core().rule, .never)
    }

    // MARK: Drafts

    func testADraftNeedsAHostAPortAndForAWifiRuleAName() {
        var draft = RouteDraft()
        XCTAssertNil(draft.route(), "no host yet")
        draft.host = " studio.lan "
        XCTAssertEqual(draft.route()?.host, "studio.lan")
        draft.portText = "0"
        XCTAssertNil(draft.route())
        draft.portText = "2200"
        draft.rule = RuleDraft(kind: .wifi)
        XCTAssertNil(draft.route(), "a Wi-Fi rule with no name matches nothing")
        draft.rule.namesText = "Home, ,Home 5G "
        XCTAssertEqual(draft.route()?.rule, .onWifi(["Home", "Home 5G"]))
        XCTAssertEqual(draft.route()?.port, 2200)
    }

    func testTheWifiRuleShowsOnlyOnAnAddressThatHasIt() {
        XCTAssertEqual(RuleDraft.Kind.offered(for: .anyOther), [.anyOther, .never])
        XCTAssertEqual(RuleDraft.Kind.offered(for: .never), [.anyOther, .never])
        XCTAssertEqual(RuleDraft.Kind.offered(for: .wifi), [.wifi, .anyOther, .never])
    }

    func testADraftOfARouteGivesTheSameRouteBack() {
        let route = DeviceRoute(name: "Home", host: "lan", port: 2200, user: "u", rule: .onWifi(["Home"]))
        XCTAssertEqual(RouteDraft(route).route(id: route.id), route)
    }

    // MARK: Network

    private struct Name: WifiNameProvider {
        let name: String?
        func currentName() async -> String? { name }
    }

    func testTheNetworkIsTheWifiNameWhenItCanBeReadAndUnknownWhenItCannot() async {
        let named = NetworkContext(wifiName: Name(name: "Home"))
        let unnamed = NetworkContext(wifiName: Name(name: nil))
        let onWifi = await named.network(for: .wifi)
        let unknown = await unnamed.network(for: .wifi)
        let cellular = await named.network(for: .cellular)
        let wired = await named.network(for: .wired)
        let offline = await named.network(for: .offline)
        let notYet = await unnamed.network(for: nil)
        XCTAssertEqual(onWifi, .wifi(ssid: "Home"))
        XCTAssertEqual(unknown, .wifi(ssid: nil))
        XCTAssertEqual(cellular, .cellular)
        XCTAssertEqual(wired, .wired)
        XCTAssertEqual(offline, .offline)
        XCTAssertEqual(notYet, .wifi(ssid: nil), "before the monitor reports, every route that may fit is tried")
    }

    func testTheDebugOverrideWinsOverTheRealNetwork() async {
        let context = NetworkContext(wifiName: Name(name: "Real"), override: .wifi(ssid: "Fake"))
        let faked = await context.network(for: .cellular)
        XCTAssertEqual(faked, .wifi(ssid: "Fake"))
        context.override = nil
        let real = await context.network(for: .wifi)
        XCTAssertEqual(real, .wifi(ssid: "Real"))
    }

    func testTheLaunchEnvironmentPicksTheDebugNetwork() {
        XCTAssertEqual(DebugNetwork.environment(["KTRLR_DEBUG_SSID": "Home"]), .wifi(ssid: "Home"))
        XCTAssertEqual(DebugNetwork.environment(["KTRLR_DEBUG_NETWORK": "wifi"]), .wifi(ssid: nil))
        XCTAssertEqual(DebugNetwork.environment(["KTRLR_DEBUG_NETWORK": "cellular"]), .cellular)
        XCTAssertEqual(DebugNetwork.environment(["KTRLR_DEBUG_NETWORK": "offline"]), .offline)
        XCTAssertEqual(DebugNetwork.environment(["KTRLR_DEBUG_SSID": "Home", "KTRLR_DEBUG_NETWORK": "cellular"]), .wifi(ssid: "Home"))
        XCTAssertNil(DebugNetwork.environment([:]))
        XCTAssertNil(DebugNetwork.environment(["KTRLR_DEBUG_SSID": ""]))
    }

    // MARK: Hub store

    private func sshStore(_ hub: FakeHub, context: NetworkContext) -> HubStore {
        let store = HubStore(factory: { _ in nil }, network: context)
        store.attach(ssh: true) { listener in
            hub.listener = listener
            return hub
        }
        return store
    }

    func testTheStoreTellsTheCoreTheNetworkBeforeItConnectsAndNamesTheRouteInUse() async {
        let hub = FakeHub()
        hub.outcome = .connected(kex: "k", postQuantum: false, hostKey: demoHostKey)
        hub.route = 1
        let store = sshStore(hub, context: NetworkContext(wifiName: Name(name: nil), override: .wifi(ssid: "Cafe")))
        store.setRouteTitles(["Home Wi-Fi", "Tailscale"])
        store.start()
        while hub.connects == 0 || store.routeInUse == nil { await Task.yield() }
        XCTAssertEqual(hub.networks.first, .wifi(ssid: "Cafe"))
        XCTAssertEqual(store.routeInUse, 1)
        hub.state = .connected(kex: "k", postQuantum: false)
        hub.listener?.onLink(link: hub.state)
        while !store.isLive { await Task.yield() }
        XCTAssertEqual(store.routeLabel, "Tailscale")
    }

    func testADeviceWithOneRouteShowsNoRouteLabel() async {
        let hub = FakeHub()
        hub.route = 0
        let store = sshStore(hub, context: NetworkContext(wifiName: Name(name: nil)))
        store.setRouteTitles(["Studio"])
        await store.refreshNetwork()
        XCTAssertEqual(store.routeInUse, 0)
        XCTAssertNil(store.routeLabel)
    }
}
