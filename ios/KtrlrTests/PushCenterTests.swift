import CryptoKit
import KtrlrCore
import SwiftUI
import UserNotifications
import XCTest

@testable import Ktrlr

@MainActor
final class FakePushSystem: PushSystem {
    var phoneName = "demo iphone"
    var status = PushPermission.granted
    /// What the person answers to the system prompt.
    var promptAnswer = PushPermission.granted
    private(set) var prompts = 0
    private(set) var tokenRequests = 0
    private(set) var unregisters = 0
    private(set) var badges: [Int] = []
    var notes: [DeliveredNote] = []
    private(set) var removed: [String] = []
    /// What APNs gives when asked. Nil is a failed registration that never answers.
    var token: Data? = Data([1, 2, 3, 4])
    weak var center: PushCenter?

    func permission() async -> PushPermission { status }

    func requestPermission() async {
        prompts += 1
        status = promptAnswer
    }

    func registerForToken() {
        tokenRequests += 1
        if let token { center?.tokenArrived(token) }
    }

    func unregister() { unregisters += 1 }
    func setBadge(_ count: Int) { badges.append(count) }
    func delivered() async -> [DeliveredNote] { notes }
    func removeDelivered(_ ids: [String]) { removed += ids }
}

final class FakeRelay: PushRelaying, @unchecked Sendable {
    @Guarded var error: PushRelayError? = nil
    @Guarded private(set) var calls: [(relay: String, token: Data, environment: PushEnvironment)] = []

    func register(relay: String, token: Data, environment: PushEnvironment) async throws -> String {
        calls.append((relay, token, environment))
        if let error { throw error }
        return "handle-\(calls.count)"
    }
}

@MainActor
final class PushCenterTests: XCTestCase {
    private let keys = PushKeyStore(service: "app.ktrlr.ios.note-key.test-\(UUID().uuidString)")
    private let device = UUID()
    private var suite = ""
    private var defaults: UserDefaults!
    private var hub = FakeHub()
    private var system = FakePushSystem()
    private var relay = FakeRelay()
    private var store: HubStore!
    private var nav = AppNavigation()
    private var center: PushCenter!
    private var scene = PushScene()

    override func setUp() async throws {
        suite = "push-\(UUID().uuidString)"
        defaults = UserDefaults(suiteName: suite)
        store = hub.makeStore()
        make()
        scene = PushScene(active: true, device: device, hasHubs: true)
    }

    override func tearDown() async throws {
        keys.delete(device)
        defaults.removePersistentDomain(forName: suite)
    }

    private func make(environment: PushEnvironment? = .sandbox) {
        center = PushCenter(store: store, navigation: nav, system: system, relay: relay, keys: keys, defaults: defaults, environment: environment)
        system.center = center
    }

    private func item(_ id: String, machine: String = "local", session: String? = "local/s-1", terminal: String? = nil, agent: String? = "claude", at: Int64 = 1) -> NeedsYouItem {
        NeedsYouItem(id: id, source: .permission, machine: machine, session: session, title: "api", repo: "acme/api", terminal: terminal, agent: agent, question: "Run it?",
            options: [NeedsYouOption(label: "Allow", detail: nil, answer: .permission(session: session ?? "", agent: agent ?? "", request: "r1", allow: true))], header: nil, multi: false, other: false, atMs: at)
    }

    private func push(items: [NeedsYouItem], sessions: [Session] = [], machines: [Machine] = [], loose: [LooseTerminal] = [], asOf: Int64? = nil) async {
        let at = asOf ?? Int64(Date().timeIntervalSince1970 * 1000)
        hub.current = Snapshot(asOfMs: at, sessions: sessions, machines: machines, looseTerminals: loose, workspaces: [], needsYou: items)
        hub.listener?.onSnapshot(snapshot: hub.current)
        await flush()
    }

    /// What the root view does on a change.
    private func update(_ change: (inout PushScene) -> Void = { _ in }) async {
        change(&scene)
        scene.live = store.isLive
        scene.snapshots = store.pushedSnapshots
        scene.unread = store.unreadChanges
        center.update(scene)
        await center.settle()
    }

    private func connect(items: [NeedsYouItem] = [], sessions: [Session] = []) async {
        hub.listener?.onLink(link: .connected(kex: "k", postQuantum: false))
        await push(items: items, sessions: sessions)
        await update()
    }

    private func disconnect() async {
        hub.listener?.onLink(link: .reconnecting)
        await flush()
        await update()
    }

    private func switchOn() async {
        await center.turnOn()
        await center.settle()
    }

    private func sealed(_ fields: [String: Any], key: Data) throws -> String {
        var note = fields
        note["v"] = 1
        note["title"] = "api"
        note["body"] = "Needs you"
        let box = try AES.GCM.seal(JSONSerialization.data(withJSONObject: note), using: SymmetricKey(data: key), authenticating: Data("ktrlr-push-1".utf8))
        return try XCTUnwrap(box.combined).base64EncodedString()
    }

    // MARK: Registration

    func testItRegistersOnceAndAgainOnlyOnAChange() async throws {
        await connect()
        XCTAssertEqual(system.prompts, 0, "never at launch")
        XCTAssertTrue(hub.pushRegistered.isEmpty, "the switch is off")

        await switchOn()
        XCTAssertEqual(hub.pushRegistered.count, 1)
        let first = try XCTUnwrap(hub.pushRegistered.first)
        XCTAssertEqual([first.device, first.name, first.handle, first.relay], [device.uuidString, "demo iphone", "handle-1", "https://relay.example/push"])
        XCTAssertEqual(first.key, try keys.key(for: device))
        XCTAssertFalse(first.showQuestion)
        XCTAssertTrue(center.isRegistered)
        XCTAssertNil(center.problem)

        await disconnect()
        await connect()
        XCTAssertEqual(hub.pushRegistered.count, 1, "nothing changed")

        center.setShowQuestion(true)
        await center.settle()
        XCTAssertEqual(hub.pushRegistered.last?.showQuestion, true)

        center.tokenArrived(Data([9, 9]))
        await center.settle()
        XCTAssertEqual(relay.calls.last?.token, Data([9, 9]))
        XCTAssertEqual(hub.pushRegistered.count, 3)

        system.phoneName = "other iphone"
        await update { $0.active = false }
        await update { $0.active = true }
        XCTAssertEqual(hub.pushRegistered.last?.name, "other iphone")

        hub.phones.relay = "https://second.example/push"
        await disconnect()
        await connect()
        XCTAssertEqual(relay.calls.last?.relay, "https://second.example/push")

        keys.delete(device)
        await disconnect()
        await connect()
        XCTAssertEqual(hub.pushRegistered.last?.key, try keys.key(for: device))
        XCTAssertEqual(hub.pushRegistered.count, 6)
    }

    func testAStaleOrUnlistedPhoneRegistersAgain() async {
        await connect()
        await switchOn()
        hub.phones.phones[0] = PushPhone(device: device.uuidString, name: "demo iphone", showQuestion: false, stale: true)
        await disconnect()
        await connect()
        XCTAssertEqual(hub.pushRegistered.count, 2)
        hub.phones.phones = []
        await disconnect()
        await connect()
        XCTAssertEqual(hub.pushRegistered.count, 3)
    }

    func testTheSavedRecordHoldsNoTokenAndNoKey() async throws {
        await connect()
        await switchOn()
        let data = try XCTUnwrap(defaults.data(forKey: "push.registrations"))
        let text = String(decoding: data, as: UTF8.self)
        let key = try XCTUnwrap(try keys.key(for: device))
        for secret in [Data([1, 2, 3, 4]).base64EncodedString(), "01020304", key.base64EncodedString(), "handle-1"] {
            XCTAssertFalse(text.contains(secret))
        }
    }

    func testTheDemoAndTheBridgeHaveNoHubToRegisterWith() async {
        scene = PushScene(active: true, device: nil, hasHubs: false, demo: true)
        await connect(items: [item("a")])
        await switchOn()
        XCTAssertEqual(hub.pushLists, 0)
        XCTAssertTrue(hub.pushRegistered.isEmpty)
        XCTAssertFalse(center.offersPermission)
    }

    func testAnEmptyRelayAndAnOldKtrlHideTheOfferAndRegisterNothing() async {
        system.status = .notDetermined
        hub.phones.relay = ""
        await connect(items: [item("a")])
        XCTAssertEqual(center.support, .off)
        XCTAssertFalse(center.offersPermission)

        hub.pushError = .Failed(kind: PushCenter.unsupported, message: "too old")
        await disconnect()
        await connect(items: [item("a")])
        XCTAssertEqual(center.support, .tooOld)
        XCTAssertFalse(center.offersPermission)
        XCTAssertNil(center.problem)
        XCTAssertTrue(relay.calls.isEmpty)
    }

    func testARelayFailureShowsAndIsTriedOnTheNextConnect() async {
        relay.error = .busy
        await connect()
        await switchOn()
        XCTAssertEqual(center.problem, PushRelayError.busy.words)
        XCTAssertEqual(relay.calls.count, 1, "no retry loop")
        await push(items: [])
        await update()
        XCTAssertEqual(relay.calls.count, 1, "a new snapshot is not a new connect")

        relay.error = nil
        await disconnect()
        await connect()
        XCTAssertNil(center.problem)
        XCTAssertEqual(hub.pushRegistered.count, 1)
    }

    func testADeniedPermissionRegistersNothing() async {
        system.status = .notDetermined
        system.promptAnswer = .denied
        await connect()
        await switchOn()
        XCTAssertEqual(system.prompts, 1)
        XCTAssertEqual(center.permission, .denied)
        XCTAssertTrue(hub.pushRegistered.isEmpty)
        XCTAssertEqual(system.tokenRequests, 0)
    }

    func testTurningOffWhileAwayUnregistersOnTheNextConnect() async {
        await connect()
        await switchOn()
        await disconnect()
        center.turnOff()
        await center.settle()
        XCTAssertEqual(system.unregisters, 1, "Apple tells the relay at once")
        XCTAssertTrue(hub.pushUnregistered.isEmpty)
        await connect()
        XCTAssertEqual(hub.pushUnregistered, [device.uuidString])
        await disconnect()
        await connect()
        XCTAssertEqual(hub.pushUnregistered.count, 1)
    }

    func testRemovingAHubSaysGoodbyeOverItsLinkWithoutWaiting() async throws {
        await connect()
        await switchOn()
        let devices = DeviceManager(store: DeviceStore(url: FileManager.default.temporaryDirectory.appendingPathComponent("push-\(UUID().uuidString).json")))
        devices.push = center
        let gate = Gate()
        hub.onPushUnregister = { await gate.wait() }
        devices.remove(Device(id: device, name: "Studio", user: "sam", routes: [DeviceRoute(name: "Home", host: "192.0.2.10", rule: .anyOtherNetwork)]), from: store)
        XCTAssertFalse(store.hasHub, "the screen does not wait for the hub")
        XCTAssertEqual(hub.disconnects, 0, "the link stays up until the goodbye is sent")
        await gate.open()
        while hub.disconnects == 0 { await Task.yield() }
        XCTAssertEqual(hub.pushUnregistered, [device.uuidString])
        scene = PushScene(active: true, device: nil, hasHubs: false)
        await update()
        XCTAssertEqual(system.unregisters, 1)
        XCTAssertEqual(system.badges.last, 0)
        XCTAssertNil(defaults.data(forKey: "push.registrations").flatMap { String(decoding: $0, as: UTF8.self).contains(device.uuidString) ? $0 : nil })
    }

    // MARK: The environment

    func testTheProfileNamesTheEnvironment() {
        func profile(_ aps: String?) -> Data {
            let entry = aps.map { "<key>aps-environment</key><string>\($0)</string>" } ?? ""
            return Data("\u{1}\u{2}junk<?xml version=\"1.0\"?><plist version=\"1.0\"><dict><key>Entitlements</key><dict>\(entry)</dict></dict></plist>\u{3}junk".utf8)
        }
        XCTAssertEqual(PushEnvironment.of(profile: profile("development"), simulator: false), .sandbox)
        XCTAssertEqual(PushEnvironment.of(profile: profile("production"), simulator: false), .production)
        XCTAssertNil(PushEnvironment.of(profile: profile(nil), simulator: false))
        XCTAssertNil(PushEnvironment.of(profile: Data("no plist".utf8), simulator: false))
        XCTAssertEqual(PushEnvironment.of(profile: nil, simulator: false), .production)
        XCTAssertEqual(PushEnvironment.of(profile: nil, simulator: true), .sandbox)
    }

    func testTheRelayMustBeHttpsOrALoopbackHost() {
        XCTAssertEqual(PushRelayClient.endpoint(relay: "https://cloud.ktrlr.app/push")?.absoluteString, "https://cloud.ktrlr.app/push/register")
        XCTAssertNotNil(PushRelayClient.endpoint(relay: "http://127.0.0.1:8080/push"))
        XCTAssertNil(PushRelayClient.endpoint(relay: "http://relay.example/push"))
        XCTAssertNil(PushRelayClient.endpoint(relay: ""))
    }

    // MARK: The offer

    func testTheOfferShowsOnlyForAQuestionOnARealHubThatWasNeverAsked() async {
        system.status = .notDetermined
        await connect()
        XCTAssertFalse(center.offersPermission, "nothing waits")
        await push(items: [item("a")])
        await update()
        XCTAssertTrue(center.offersPermission)
        await disconnect()
        XCTAssertFalse(center.offersPermission, "not connected")
        await connect(items: [item("a")])
        center.dismissOffer()
        XCTAssertFalse(center.offersPermission)
        make()
        await update()
        XCTAssertTrue(center.offerDismissed, "for good")
    }

    func testABuildWithoutPushOffersNothing() async {
        system.status = .notDetermined
        make(environment: nil)
        await connect(items: [item("a")])
        XCTAssertFalse(center.offersPermission)
        XCTAssertEqual(hub.pushLists, 0)
    }

    // MARK: Badge and mark seen

    func testTheBadgeFollowsLiveSnapshotsWhileActive() async {
        await update()
        XCTAssertTrue(system.badges.isEmpty, "a cached snapshot says nothing")
        await connect(items: [item("a"), item("b", session: "local/s-2")])
        XCTAssertEqual(system.badges.last, 2)
        await update { $0.active = false }
        let before = system.badges.count
        await push(items: [])
        await update()
        XCTAssertEqual(system.badges.count, before)
        await update { $0.active = true }
        XCTAssertEqual(system.badges.last, 0)
    }

    func testTheBadgeAlsoCountsWhatHasNoNeedsYouItem() async {
        hub.unread = UnreadNeeds(ids: [4, 7], withoutItem: 1)
        await connect(items: [item("a")])
        XCTAssertEqual(system.badges.last, 2, "an agent and a pull request")
        hub.unread = nil
        await push(items: [item("a")])
        await update()
        XCTAssertEqual(system.badges.last, 1, "a hub that does not answer leaves what the snapshot shows")
    }

    func testTheBadgeFollowsWhatIsReadElsewhereWithNoSnapshot() async {
        hub.unread = UnreadNeeds(ids: [7], withoutItem: 1)
        await connect()
        XCTAssertEqual(system.badges.last, 1)
        let snapshots = store.pushedSnapshots
        hub.unread = UnreadNeeds(ids: [], withoutItem: 0)
        hub.listener?.onUnread()
        await flush()
        await update()
        XCTAssertEqual(system.badges.last, 0)
        XCTAssertEqual(store.pushedSnapshots, snapshots)
    }

    func testEnteringTheDemoSetsNoBadge() async {
        scene = PushScene(active: true, hasHubs: false)
        await update()
        let before = system.badges
        hub.listener?.onLink(link: .connected(kex: "k", postQuantum: false))
        await push(items: [item("a")])
        await update { $0.demo = true }
        XCTAssertEqual(system.badges, before)
    }

    func testAnAnswerTheHubTookMarksItsTargetSeen() async {
        await connect(items: [item("a", machine: "box", session: "box/s-1")])
        let one = store.needsYou[0]
        hub.answerError = .Failed(kind: "internal", message: "boom")
        await store.answer(one, option: 0)
        await Task.yield()
        XCTAssertTrue(hub.seen.isEmpty)
        hub.answerError = nil
        await store.answer(one, option: 0)
        while hub.seen.isEmpty { await Task.yield() }
        XCTAssertEqual(hub.seen, [PushTarget(machine: "box", session: "box/s-1", agent: "claude", terminal: nil)])
        try? await store.send(answer: .permission(session: "local/s-9", agent: "pi", request: "r", allow: true))
        while hub.seen.count < 2 { await Task.yield() }
        XCTAssertEqual(hub.seen.last, PushTarget(machine: "local", session: "local/s-9", agent: "pi", terminal: nil))
    }

    func testAnAnsweredAskLeavesItsRowToTheDaemon() async {
        await connect()
        try? await store.send(answer: .ask(id: "local/ask-1", options: ["Yes"], note: nil))
        try? await store.send(answer: .terminal(terminal: "box/t7", seen: "Which?", picks: ["a"], text: nil))
        while hub.seen.isEmpty { await Task.yield() }
        await flush()
        XCTAssertEqual(hub.seen, [PushTarget(machine: "box", session: nil, agent: nil, terminal: "box/t7")])
    }

    // MARK: Taps

    private func note(_ fields: [String: Any]) throws -> String {
        try sealed(fields, key: keys.makeKey(for: device))
    }

    func testATapFromAColdStartWaitsForTheUnlockAndOpensThePartThatAsks() async throws {
        for (machine, id) in [("local", "local/s-1"), ("box", "box/s-1")] {
            nav = AppNavigation()
            make()
            scene = PushScene(active: true, device: device, hasHubs: true, locked: true)
            center.tapped(sealed: try note(["machine": machine, "session": "s-1", "agent": "claude"]))
            await connect(items: [item("a", machine: machine, session: id)], sessions: [session(id, name: "api", machine: machine)])
            XCTAssertTrue(nav.path.isEmpty, "held until the unlock")
            await update { $0.locked = false }
            XCTAssertGreaterThan(hub.refreshes, 0, "read again before it picks the part")
            XCTAssertEqual(nav.path, NavigationPath([SessionRef(id: id, part: "agent:claude")]), machine)
            while hub.seen.last?.machine != machine { await Task.yield() }
            hub.listener?.onLink(link: .reconnecting)
            await flush()
        }
    }

    func testATapReadsTheHubBeforeItPicksThePart() async throws {
        await connect(sessions: [session("local/s-1", name: "api")])
        // The question the hub has, which no snapshot on this phone shows yet.
        hub.current = Snapshot(asOfMs: hub.current.asOfMs, sessions: hub.current.sessions, machines: [], looseTerminals: [], workspaces: [], needsYou: [item("a")])
        center.tapped(sealed: try note(["machine": "local", "session": "s-1", "agent": "claude"]))
        await center.settle()
        XCTAssertEqual(nav.path, NavigationPath([SessionRef(id: "local/s-1", part: "agent:claude")]))
    }

    func testAnAnsweredItemOpensItsSession() async throws {
        await connect(sessions: [session("local/s-1", name: "api")])
        center.tapped(sealed: try note(["machine": "local", "session": "s-1", "agent": "claude"]))
        await center.settle()
        XCTAssertEqual(nav.path, NavigationPath([SessionRef(id: "local/s-1")]))
    }

    func testALooseTerminalOpensAndWhatIsGoneOpensNeedsYou() async throws {
        hub.listener?.onLink(link: .connected(kex: "k", postQuantum: false))
        await push(items: [], loose: [LooseTerminal(address: "t9", name: "bash", machine: "local", status: nil)])
        await update()
        center.tapped(sealed: try note(["machine": "local", "terminal": "t9"]))
        await center.settle()
        XCTAssertEqual(nav.path, NavigationPath([LooseTerminalRef(address: "t9", name: "bash", machine: "local")]))
        center.tapped(sealed: try note(["machine": "local", "session": "gone"]))
        await center.settle()
        XCTAssertEqual(nav.path, NavigationPath([Place.needsYou]))
    }

    func testAnUnreachableHubOpensTheSessionFromTheCache() async throws {
        hub.current = Snapshot(asOfMs: 1, sessions: [session("local/s-1", name: "api")], machines: [], looseTerminals: [], workspaces: [], needsYou: [])
        store = hub.makeStore()
        make()
        center.tapped(sealed: try note(["machine": "local", "session": "s-1"]))
        await update()
        XCTAssertTrue(nav.path.isEmpty, "the hub may still answer")
        await update { $0.unreachable = true }
        XCTAssertEqual(nav.path, NavigationPath([SessionRef(id: "local/s-1")]))
        XCTAssertTrue(hub.seen.isEmpty)
    }

    func testANoteThatDoesNotOpenGoesToNeedsYou() async throws {
        center.tapped(sealed: try sealed(["machine": "local", "session": "s-1"], key: Data(repeating: 7, count: 32)))
        await update()
        XCTAssertEqual(nav.path, NavigationPath([Place.needsYou]))
    }

    func testATapLeavesTheDemoAlone() async throws {
        center.tapped(sealed: try note(["machine": "local", "session": "s-1"]))
        scene = PushScene(active: true, hasHubs: false, demo: true)
        await update()
        XCTAssertTrue(nav.path.isEmpty)
        await update { $0.demo = false }
        XCTAssertTrue(nav.path.isEmpty, "the tap is dropped, not held")
    }

    // MARK: Delivered notes

    func testAPullRequestNoteStaysUntilItsRowIsRead() async throws {
        system.notes = [DeliveredNote(id: "review", sealed: try note(["machine": "local", "session": "s-1", "notification": 7]), date: Date().addingTimeInterval(-60))]
        hub.unread = UnreadNeeds(ids: [7], withoutItem: 1)
        await connect(sessions: [session("local/s-1", name: "api")])
        XCTAssertEqual(system.removed, [], "opening the app must keep a pull request note that still waits for the person")
        hub.unread = nil
        await push(items: [], sessions: [session("local/s-1", name: "api")])
        await update()
        XCTAssertEqual(system.removed, [], "a hub that does not answer says nothing")
        hub.unread = UnreadNeeds(ids: [], withoutItem: 0)
        await push(items: [], sessions: [session("local/s-1", name: "api")])
        await update()
        XCTAssertEqual(system.removed, ["review"])
    }

    func testAnArrivingNoteThatTheInAppBannerAnnouncesOnlyGoesToNotificationCenter() async throws {
        // An agent of s-1 waits. That says nothing about the other notes of the session.
        await connect(items: [item("a")], sessions: [session("local/s-1", name: "api")])
        let cases: [([String: Any], Bool)] = [
            (["machine": "local", "session": "s-1", "agent": "claude", "notification": 6, "listed": true], false),
            (["machine": "local", "session": "s-1", "notification": 7], true),
            (["machine": "local", "session": "s-1", "agent": "claude", "notification": 8], true),
            (["machine": "local", "terminal": "t9", "notification": 9], true),
            (["machine": "local", "notification": 10], true),
            (["machine": "local", "notification": 11, "listed": true], false),
        ]
        for (fields, shows) in cases { XCTAssertEqual(center.presentation(arriving: try note(fields)), shows ? [.banner, .list, .sound] : [.list], "\(fields)") }
        XCTAssertEqual(center.presentation(arriving: nil), [])
        await disconnect()
        XCTAssertTrue(center.presentation(arriving: try note(cases[0].0)).contains(.banner), "with the link down no in-app banner can announce it")
    }

    func testANoteAboutAQuestionThatWaitedBeforeTheAppOpenedStaysInNotificationCenter() async throws {
        // The banner policy takes the first live snapshot as its baseline, so no in-app banner tells of what it holds.
        await connect(items: [item("a")], sessions: [session("local/s-1", name: "api")])
        var banners = BannerPolicy()
        banners.update(BannerInput(hasLiveData: store.pushedSnapshots > 0, items: store.bannerItems, sessions: store.bannerSessions, location: BannerLocation()))
        XCTAssertNil(banners.current)
        let arriving = try note(["machine": "local", "session": "s-1", "agent": "claude", "notification": 7, "listed": true])
        XCTAssertTrue(center.presentation(arriving: arriving).contains(.list))
    }

    func testANoteStaysWhileItsRowIsUnreadThoughNeedsYouDoesNotListIt() async throws {
        system.notes = [DeliveredNote(id: "raised", sealed: try note(["machine": "local", "session": "s-1", "agent": "claude", "notification": 7]), date: Date().addingTimeInterval(-60))]
        hub.unread = UnreadNeeds(ids: [7], withoutItem: 1)
        await connect(sessions: [session("local/s-1", name: "api")])
        XCTAssertEqual(system.removed, [], "a note of ktrl notification raise --agent has no Needs you item")
        hub.unread = UnreadNeeds(ids: [], withoutItem: 0)
        await push(items: [], sessions: [session("local/s-1", name: "api")])
        await update()
        XCTAssertEqual(system.removed, ["raised"])
    }

    func testAnotherHubsNotesTouchNothingOfTheHubOnScreen() async throws {
        let other = UUID()
        defer { keys.delete(other) }
        let theirs = try sealed(["machine": "local", "session": "s-1", "agent": "claude", "terminal": "t9", "notification": 7, "listed": true], key: keys.makeKey(for: other))
        _ = try keys.makeKey(for: device)
        system.notes = [DeliveredNote(id: "theirs", sealed: theirs, date: Date().addingTimeInterval(-60))]
        hub.listener?.onLink(link: .connected(kex: "k", postQuantum: false))
        await push(items: [item("a")], sessions: [session("local/s-1", name: "api")], loose: [LooseTerminal(address: "t9", name: "bash", machine: "local", status: nil)])
        await update()
        XCTAssertEqual(system.removed, [], "row 7 of this hub is another row")
        XCTAssertTrue(center.presentation(arriving: theirs).contains(.banner), "no in-app banner is about another hub")

        center.tapped(sealed: theirs)
        await center.settle()
        await flush()
        XCTAssertEqual(nav.path, NavigationPath([Place.needsYou]))
        XCTAssertTrue(hub.seen.isEmpty, "a tap must not read a row of this hub")
    }

    func testATapOnAPullRequestNoteReadsOnlyItsRow() async throws {
        await connect(items: [item("a")], sessions: [session("local/s-1", name: "api")])
        center.tapped(sealed: try note(["machine": "local", "session": "s-1", "notification": 7]))
        await center.settle()
        while hub.seen.isEmpty { await Task.yield() }
        XCTAssertEqual(hub.seen.map(\.notification), [7], "the core reads a session alone by this row")
    }

    func testNotesOfAnsweredQuestionsGoAway() async throws {
        let before = Date().addingTimeInterval(-60)
        system.notes = [
            DeliveredNote(id: "waits", sealed: try note(["machine": "local", "session": "s-1", "agent": "claude", "notification": 1]), date: before),
            DeliveredNote(id: "answered", sealed: try note(["machine": "local", "session": "s-2", "agent": "claude", "notification": 2]), date: before),
            DeliveredNote(id: "test", sealed: try note(["machine": "local"]), date: before),
            DeliveredNote(id: "away", sealed: try note(["machine": "attic", "session": "s-3", "agent": "claude", "notification": 3]), date: before),
            DeliveredNote(id: "newer", sealed: try note(["machine": "local", "session": "s-4", "notification": 4]), date: Date().addingTimeInterval(60)),
            DeliveredNote(id: "unopened", sealed: try sealed(["machine": "local", "session": "s-5", "notification": 5], key: Data(repeating: 7, count: 32)), date: before),
            DeliveredNote(id: "other", sealed: nil, date: before),
        ]
        hub.unread = UnreadNeeds(ids: [1, 3], withoutItem: 0)
        hub.listener?.onLink(link: .connected(kex: "k", postQuantum: false))
        await push(items: [item("a")], machines: [machine("attic", link: "offline")])
        await update { $0.active = false }
        XCTAssertTrue(system.removed.isEmpty)
        await update { $0.active = true }
        XCTAssertEqual(Set(system.removed), ["answered", "test"], "nothing waits for a test note")
    }

    func testANoteReadElsewhereAsItArrivesGoesAwayWithNoOtherChange() async throws {
        center.reviewAgainAfter = .zero
        system.notes = [DeliveredNote(id: "quick", sealed: try note(["machine": "local", "session": "s-2", "agent": "claude", "notification": 2]), date: Date())]
        await connect()
        XCTAssertTrue(system.removed.isEmpty, "too close to the time of the state")
        hub.confirmed = Int64(Date().addingTimeInterval(10).timeIntervalSince1970 * 1000)
        while system.removed.isEmpty { await Task.yield() }
        XCTAssertEqual(system.removed, ["quick"])
    }
}

/// Holds a fake call until the test lets it go.
actor Gate {
    private var isOpen = false
    private var waiting: [CheckedContinuation<Void, Never>] = []

    func wait() async {
        if isOpen { return }
        await withCheckedContinuation { waiting.append($0) }
    }

    func open() {
        isOpen = true
        waiting.forEach { $0.resume() }
        waiting = []
    }
}
