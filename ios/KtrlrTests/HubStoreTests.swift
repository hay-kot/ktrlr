import Foundation
import KtrlrCore
import XCTest

@testable import Ktrlr

/// A property of a test double behind a lock. A double's async methods run off the main actor, and the app may call two of them at
/// once, while the test reads and sets the same properties on the main actor.
@propertyWrapper
final class Guarded<Value>: @unchecked Sendable {
    private let lock = NSLock()
    private var value: Value

    init(wrappedValue: Value) { value = wrappedValue }

    var wrappedValue: Value {
        get { lock.withLock { value } }
        // Not `set`: an append or a `+=` would read and write under two locks, and a call in between would be lost.
        _modify {
            lock.lock()
            defer { lock.unlock() }
            yield &value
        }
    }
}

/// A hub the test drives: it keeps the listener the store gave it and answers from what the test set.
final class FakeHub: HubClient, @unchecked Sendable {
    @Guarded var listener: HubListener? = nil
    @Guarded var current: Snapshot
    @Guarded var state: LinkState
    @Guarded private(set) var wakes = 0
    @Guarded private(set) var refreshes = 0

    init(snapshot: Snapshot = emptySnapshot, link: LinkState = .offline(reason: "not connected yet")) {
        current = snapshot
        state = link
    }

    @Guarded private(set) var deviceName: String? = nil

    func setDeviceName(name: String) { deviceName = name }
    func snapshot() -> Snapshot { current }
    /// The time the hub confirmed last, when it is later than its snapshot's.
    @Guarded var confirmed: Int64? = nil
    /// What happened to the cache, in order.
    @Guarded private(set) var cacheCalls: [String] = []

    func asOfMs() -> Int64 { confirmed ?? current.asOfMs }
    func saveCache() { cacheCalls.append("save") }
    func closeCache() { cacheCalls.append("close") }
    func link() -> LinkState { state }
    func start() async {}
    func stop() async {}
    @Guarded var refreshError: HubError? = nil

    func refresh() async throws {
        refreshes += 1
        if let refreshError { throw refreshError }
    }
    func wake() { wakes += 1 }

    @Guarded private(set) var networks: [NetworkKind] = []
    @Guarded var route: UInt32? = nil

    func setNetwork(network: NetworkKind) async { networks.append(network) }
    func routeInUse() -> UInt32? { route }

    @Guarded var outcome = ConnectOutcome.unreachable(step: .tcp, message: "a fake does not connect")
    @Guarded private(set) var connects = 0
    @Guarded private(set) var disconnects = 0
    /// A connect takes its outcome at the start and returns it when this ends.
    @Guarded var holdConnect: (@Sendable () async -> Void)? = nil

    func connectAndRetry() async -> ConnectOutcome {
        connects += 1
        let result = outcome
        await holdConnect?()
        return result
    }

    func disconnect() async { disconnects += 1 }

    @Guarded private(set) var answered: [Answer] = []
    @Guarded var answerError: HubError? = nil

    @Guarded var phones = PushPhones(relay: "https://relay.example/push", phones: [])
    @Guarded var pushError: HubError? = nil
    @Guarded var unregisterError: HubError? = nil
    @Guarded private(set) var pushLists = 0
    @Guarded private(set) var pushRegistered: [(device: String, name: String, handle: String, relay: String, key: Data, showQuestion: Bool)] = []
    @Guarded private(set) var pushUnregistered: [String] = []
    @Guarded private(set) var seen: [PushTarget] = []
    @Guarded var onPushUnregister: (@Sendable () async -> Void)? = nil

    func pushList() async throws -> PushPhones {
        pushLists += 1
        if let pushError { throw pushError }
        return phones
    }

    func pushRegister(device: String, name: String, handle: String, relay: String, key: Data, showQuestion: Bool) async throws {
        if let pushError { throw pushError }
        pushRegistered.append((device, name, handle, relay, key, showQuestion))
        phones.phones.removeAll { $0.device == device }
        phones.phones.append(PushPhone(device: device, name: name, showQuestion: showQuestion, stale: false))
    }

    func pushUnregister(device: String) async throws {
        await onPushUnregister?()
        if let unregisterError { throw unregisterError }
        pushUnregistered.append(device)
        phones.phones.removeAll { $0.device == device }
    }

    func markSeen(target: PushTarget) async throws { seen.append(target) }

    /// Nil is a hub that does not answer.
    @Guarded var unread: UnreadNeeds? = UnreadNeeds(ids: [], withoutItem: 0)

    func unreadNeeds() async throws -> UnreadNeeds {
        guard let unread else { throw HubError.Failed(kind: "unavailable", message: "the hub did not answer") }
        return unread
    }

    /// Runs while an answer is on its way, as a hub that is slow to take it.
    @Guarded var whileAnswering: (() async -> Void)? = nil

    func answer(answer: Answer) async throws {
        await whileAnswering?()
        if let answerError { throw answerError }
        answered.append(answer)
    }

    func recheckQuestion(terminal: String) async throws {}

    func openTerminal(address: String, cols: UInt16, rows: UInt16, palette: TermPalette, listener: TerminalListener) async throws -> Terminal {
        throw HubError.Failed(kind: "unavailable", message: "a fake has no terminals")
    }

    func openConversation(session: String, agent: String, listener: ConversationListener) async throws -> Conversation {
        throw HubError.Failed(kind: "unavailable", message: "a fake has no conversations")
    }

    @Guarded var choices: [String: NewSessionChoices] = [:]
    @Guarded var defaultAgent: String? = nil
    @Guarded var createResult: Result<CreatedSession, HubError> = .failure(.Failed(kind: "unavailable", message: "a fake creates nothing"))
    @Guarded var failure: String? = nil
    @Guarded private(set) var created: [NewSessionForm] = []

    func newSessionChoices(machine: String) async throws -> NewSessionChoices {
        guard let choices = choices[machine] else { throw HubError.Failed(kind: "unavailable", message: "\(machine) did not answer") }
        return choices
    }

    @Guarded var past = PastConversations(agent: "Claude", conversations: [], note: nil)
    @Guarded private(set) var pastAsked: [(form: NewSessionForm, query: String)] = []

    func pastConversations(form: NewSessionForm, query: String) async throws -> PastConversations {
        pastAsked.append((form, query))
        return past
    }

    func newSessionDefaultAgent(machine: String, repo: RepoChoice?) async -> String? { defaultAgent }

    func createSession(form: NewSessionForm) async throws -> CreatedSession {
        created.append(form)
        return try createResult.get()
    }

    func createFailure(runId: String) async throws -> String? { failure }

    @Guarded var folders: [String: NewTerminalFolders] = [:]
    @Guarded var startResult: Result<StartedTerminal, HubError> = .failure(.Failed(kind: "unavailable", message: "a fake starts nothing"))
    @Guarded private(set) var startedTerminals: [[String?]] = []

    func newTerminalFolders(machine: String) async throws -> NewTerminalFolders {
        guard let folders = folders[machine] else { throw HubError.Failed(kind: "unavailable", message: "\(machine) did not answer") }
        return folders
    }

    func startTerminal(machine: String, path: String?) async throws -> StartedTerminal {
        startedTerminals.append([machine, path])
        return try startResult.get()
    }

    enum LifecycleCall: Equatable {
        case risk(String)
        case run(String, SessionAction)
        case recycle(String)
        case rename(String, String)
        case openPart(String, NewPart)
        case closePart(String, String)
        case closeTerminal(String)
        case renamePart(String, String, String)
        case renameTerminal(String, String, String)
    }

    @Guarded private(set) var lifecycleCalls: [LifecycleCall] = []
    @Guarded var risk = RecycleRisk(owned: true, branch: "main", dirty: [], unpushed: [], reason: nil)
    @Guarded var recycleOutcome = RecycleOutcome.recycled
    @Guarded var lifecycleError: HubError? = nil

    private func record(_ call: LifecycleCall) throws {
        lifecycleCalls.append(call)
        if let lifecycleError { throw lifecycleError }
    }

    func recycleRisk(session: String) async throws -> RecycleRisk {
        try record(.risk(session))
        return risk
    }

    func runSessionAction(session: String, action: SessionAction) async throws { try record(.run(session, action)) }

    func recycleSession(session: String) async throws -> RecycleOutcome {
        try record(.recycle(session))
        return recycleOutcome
    }

    func renameSession(session: String, name: String) async throws { try record(.rename(session, name)) }
    func openPart(session: String, part: NewPart) async throws -> String {
        try record(.openPart(session, part))
        return "terminal:t9"
    }
    func closePart(session: String, part: String) async throws { try record(.closePart(session, part)) }
    func closeTerminal(address: String) async throws { try record(.closeTerminal(address)) }
    func renamePart(session: String, part: String, name: String) async throws { try record(.renamePart(session, part, name)) }
    func renameTerminal(machine: String, address: String, name: String) async throws { try record(.renameTerminal(machine, address, name)) }
    func agentsOn(machine: String) async throws -> [AgentChoice] { [] }
    func sessionConversations(session: String, agent: String, query: String) async throws -> PastConversations { PastConversations(agent: agent, conversations: [], note: nil) }

    enum FeedCall: Equatable {
        case archive(String, Bool)
        case notify(String, String)
        case cards(String, String)
    }

    @Guarded var feedViews: [String: FeedView] = [:]
    @Guarded var cardViews: [String: CardView] = [:]
    @Guarded private(set) var openedFeeds: [FakeFeed] = []
    @Guarded private(set) var feedCalls: [FeedCall] = []
    @Guarded var feedError: HubError? = nil
    @Guarded var image: Data? = nil

    func feed(_ inbox: String, listener: FeedListener) -> any OpenFeedProtocol {
        let feed = FakeFeed(view: feedViews[inbox] ?? FeedView(open: CardList(cards: [], hasMore: false, isLoaded: false), archived: CardList(cards: [], hasMore: false, isLoaded: false), problem: nil, isCurrent: true), listener: listener)
        openedFeeds.append(feed)
        return feed
    }

    func card(_ item: String, listener: CardListener) -> any OpenCardProtocol {
        FakeCard(shown: cardViews[item] ?? CardView(card: nil, updates: [], isLoaded: false, pull: nil, pullProblem: nil, problem: nil))
    }

    func archiveCard(item: String, archived: Bool) async throws {
        feedCalls.append(.archive(item, archived))
        if let feedError { throw feedError }
    }

    func setFeedNotify(inbox: String, notify: String) async throws {
        feedCalls.append(.notify(inbox, notify))
        if let feedError { throw feedError }
    }

    func setFeedCards(inbox: String, cards: String) async throws {
        feedCalls.append(.cards(inbox, cards))
        if let feedError { throw feedError }
    }

    func cardImage(item: String) async throws -> Data {
        guard let image else { throw HubError.Failed(kind: "not_found", message: "a fake has no image") }
        return image
    }
}

final class FakeFeed: OpenFeedProtocol, @unchecked Sendable {
    @Guarded var shown: FeedView
    let listener: FeedListener
    @Guarded private(set) var reads = 0
    @Guarded private(set) var more: [Bool] = []
    /// `loadMore` does not return while this is set.
    @Guarded var holdsMore = false

    init(view: FeedView, listener: FeedListener) {
        shown = view
        self.listener = listener
    }

    func view() -> FeedView { shown }
    func reload() async throws { reads += 1 }
    func loadMore(archived: Bool) async throws {
        more.append(archived)
        while holdsMore { await Task.yield() }
    }
    @Guarded private(set) var marks: [String: Bool] = [:]
    func markRead(items: [String]) async throws { for item in items { marks[item] = true } }
    func markUnread(item: String) async throws { marks[item] = false }
}

final class FakeCard: OpenCardProtocol, @unchecked Sendable {
    private let shown: CardView

    init(shown: CardView) { self.shown = shown }

    func view() -> CardView { shown }
    func reload() async throws {}
    func markRead() async throws {}
}

extension FakeHub {
    /// A store over this hub, which keeps the listener the store gives it.
    @MainActor
    func makeStore() -> HubStore {
        HubStore { listener in
            self.listener = listener
            return self
        }
    }
}

/// The relay hands callbacks to the main queue; one more block behind them means they have all run.
@MainActor
func flush() async {
    await withCheckedContinuation { continuation in
        DispatchQueue.main.async { continuation.resume() }
    }
}

func machine(_ name: String, link: String = "connected") -> Machine {
    Machine(name: name, link: link, error: nil, lastSeenMs: nil, version: nil, target: nil, stale: false, asOfMs: nil)
}

let emptySnapshot = Snapshot(asOfMs: 0, sessions: [], machines: [], looseTerminals: [], workspaces: [], needsYou: [])

func session(_ id: String, name: String, status: String? = nil, repo: String = "acme/api", machine: String = "local", tags: [String] = [], stale: Bool = false, state: String = "active", refuses: [String] = []) -> Session {
    Session(id: id, name: name, machine: machine, kind: "code", state: state, status: status, repo: repo, workspace: nil, branch: nil, tags: tags, terminals: [], agents: [], pr: nil, refuses: refuses, updatedMs: 0, stale: stale)
}

@MainActor
final class HubStoreTests: XCTestCase {
    private func store(_ hub: FakeHub) -> HubStore {
        hub.makeStore()
    }

    func testEveryHubLearnsThePhonesNameBeforeItConnects() {
        let (first, second) = (FakeHub(), FakeHub())
        let store = HubStore(factory: { _ in first })
        XCTAssertEqual(first.deviceName, UIDevice.current.name)
        store.attach(ssh: false) { _ in second }
        XCTAssertEqual(second.deviceName, UIDevice.current.name)
    }

    func testAnSshHubThatCannotConnectShowsOfflineWithWhyAndTriesAgainOnWake() async {
        let hub = FakeHub()
        hub.outcome = .keyRefused(publicKeyLine: "x")
        let store = HubStore(factory: { _ in nil })
        store.attach(ssh: true) { listener in
            hub.listener = listener
            return hub
        }
        store.start()
        await flush()
        while store.connectIssue == nil { await Task.yield() }
        XCTAssertEqual(store.connectIssue, .keyRefused(publicKeyLine: "x"))
        guard case .offline(let reason) = store.link else { return XCTFail("\(store.link)") }
        XCTAssertTrue(reason.contains("authorized_keys"), reason)

        hub.outcome = .connected(kex: "k", postQuantum: false, hostKey: demoHostKey)
        store.wake()
        while hub.connects < 2 { await Task.yield() }
        await flush()
        XCTAssertNil(store.connectIssue)
    }

    func testAnUnlockConnectsAgainOnceAndForgetsTheFailureAtOnce() async {
        let hub = FakeHub()
        hub.outcome = .unreachable(step: .auth, message: "User interaction required.")
        let store = HubStore(factory: { _ in nil })
        store.attach(ssh: true) { listener in
            hub.listener = listener
            return hub
        }
        store.start()
        while store.connectIssue == nil { await Task.yield() }

        hub.outcome = .connected(kex: "k", postQuantum: false, hostKey: demoHostKey)
        store.keyReady()
        XCTAssertNil(store.connectIssue, "gone before the app shows")
        // The app gets active right after the unlock.
        store.wake()
        while hub.connects < 2 { await Task.yield() }
        await flush()
        XCTAssertEqual(hub.connects, 2)
        XCTAssertNil(store.connectIssue)
    }

    func testAnUnlockWhileTheCoreTriesAgainForgetsTheFailureToo() async {
        let hub = FakeHub()
        hub.outcome = .unreachable(step: .auth, message: "User interaction required.")
        let store = HubStore(factory: { _ in nil })
        store.attach(ssh: true) { listener in
            hub.listener = listener
            return hub
        }
        store.start()
        while store.connectIssue == nil { await Task.yield() }
        hub.listener?.onLink(link: .reconnecting)
        await flush()

        hub.outcome = .connected(kex: "k", postQuantum: false, hostKey: demoHostKey)
        store.keyReady()
        XCTAssertNil(store.connectIssue)
        XCTAssertEqual(store.link, .connecting, "a tapped note waits for the hub")
        while hub.connects < 2 { await Task.yield() }
        await flush()
        XCTAssertEqual(hub.connects, 2)
    }

    func testAConnectThatFailedToSignBeforeTheUnlockIsTriedAgain() async {
        let hub = FakeHub()
        hub.outcome = .unreachable(step: .auth, message: "User interaction required.")
        let (gate, open) = AsyncStream<Void>.makeStream()
        hub.holdConnect = { for await _ in gate { break } }
        let store = HubStore(factory: { _ in nil })
        store.attach(ssh: true) { listener in
            hub.listener = listener
            return hub
        }
        store.start()
        while hub.connects == 0 { await Task.yield() }

        store.keyReady()
        hub.holdConnect = nil
        hub.outcome = .connected(kex: "k", postQuantum: false, hostKey: demoHostKey)
        open.yield()
        let limit = Date().addingTimeInterval(10)
        while hub.connects < 2, Date() < limit { await Task.yield() }
        await flush()
        XCTAssertNil(store.connectIssue)
        XCTAssertEqual(hub.connects, 2)
    }

    func testAFailedSignatureThatALaterDeadRouteHidesIsTriedAgain() async {
        let hub = FakeHub()
        // The core reports the step of the last route it tried.
        hub.outcome = .unreachable(step: .tcp, message: "User interaction required.; the second route did not answer")
        let (gate, open) = AsyncStream<Void>.makeStream()
        hub.holdConnect = { for await _ in gate { break } }
        let store = HubStore(factory: { _ in nil })
        store.attach(ssh: true) { listener in
            hub.listener = listener
            return hub
        }
        store.start()
        while hub.connects == 0 { await Task.yield() }

        store.keyReady()
        hub.holdConnect = nil
        hub.outcome = .connected(kex: "k", postQuantum: false, hostKey: demoHostKey)
        open.yield()
        let limit = Date().addingTimeInterval(10)
        while hub.connects < 2, Date() < limit { await Task.yield() }
        await flush()
        XCTAssertNil(store.connectIssue)
        XCTAssertEqual(hub.connects, 2)
    }

    func testAnUnlockDoesNotDialAgainWhenTheConnectGotThrough() async {
        let hub = FakeHub()
        hub.outcome = .connected(kex: "k", postQuantum: false, hostKey: demoHostKey)
        let store = HubStore(factory: { _ in nil })
        store.attach(ssh: true) { listener in
            hub.listener = listener
            return hub
        }
        store.start()
        while hub.connects == 0 { await Task.yield() }
        await flush()
        XCTAssertEqual(store.link, .connecting, "the core still reads")

        store.keyReady()
        await flush()
        XCTAssertEqual(hub.connects, 1)
        XCTAssertEqual(hub.wakes, 1)
    }

    func testAnUnlockLeavesAChangedHostKeyShut() async {
        let hub = FakeHub()
        hub.outcome = .hostKeyChanged(pinned: "ssh-ed25519 AAAA", offered: demoHostKey)
        let store = HubStore(factory: { _ in nil })
        store.attach(ssh: true) { listener in
            hub.listener = listener
            return hub
        }
        store.start()
        while store.connectIssue == nil { await Task.yield() }
        store.keyReady()
        await flush()
        XCTAssertNotNil(store.changedHostKey)
        XCTAssertEqual(hub.connects, 1)
    }

    func testAnUnlockLeavesALiveLinkAlone() async {
        let hub = FakeHub()
        hub.outcome = .connected(kex: "k", postQuantum: false, hostKey: demoHostKey)
        let store = HubStore(factory: { _ in nil })
        store.attach(ssh: true) { listener in
            hub.listener = listener
            return hub
        }
        store.start()
        while hub.connects == 0 { await Task.yield() }
        hub.listener?.onLink(link: .connected(kex: "k", postQuantum: false))
        await flush()
        store.keyReady()
        await flush()
        XCTAssertEqual(hub.connects, 1)
        XCTAssertEqual(hub.wakes, 1)
        XCTAssertTrue(store.isLive)
    }

    func testAHubThatComesUpOnItsOwnAfterAFailedConnectClearsTheIssue() async {
        let hub = FakeHub()
        hub.outcome = .unreachable(step: .tcp, message: "the hub did not answer")
        let store = HubStore(factory: { _ in nil })
        store.attach(ssh: true) { listener in
            hub.listener = listener
            return hub
        }
        store.start()
        while hub.connects == 0 { await Task.yield() }
        await flush()
        XCTAssertNotNil(store.connectIssue)
        XCTAssertFalse(store.isLive)

        // The core tried again by itself and got through.
        hub.listener?.onLink(link: .connected(kex: "k", postQuantum: false))
        await flush()
        XCTAssertTrue(store.isLive)
        XCTAssertNil(store.connectIssue)
        XCTAssertEqual(hub.connects, 1)
    }

    func testPullToRefreshConnectsAgainAfterAConnectThatFailed() async {
        let hub = FakeHub()
        hub.outcome = .keyRefused(publicKeyLine: "x")
        let store = HubStore(factory: { _ in nil })
        store.attach(ssh: true) { _ in hub }
        store.start()
        while hub.connects == 0 { await Task.yield() }
        await flush()
        await store.refresh()
        while hub.connects < 2 { await Task.yield() }
        XCTAssertEqual(hub.wakes, 0, "a hub that never connected has no link to wake")
    }

    func testAChangedHostKeyStopsEveryRetry() async {
        let hub = FakeHub()
        hub.outcome = .hostKeyChanged(pinned: "ssh-ed25519 AAAA", offered: demoHostKey)
        let store = HubStore(factory: { _ in nil })
        store.attach(ssh: true) { _ in hub }
        store.start()
        while hub.connects == 0 { await Task.yield() }
        await flush()
        XCTAssertNotNil(store.changedHostKey)
        store.wake()
        await flush()
        XCTAssertEqual(hub.connects, 1, "nothing connects again until the device is removed")
        store.detach()
        XCTAssertNil(store.changedHostKey)
        XCTAssertFalse(store.hasHub)
    }

    func testAColdStartShowsTheCachedSnapshotAsStaleUntilTheHubConnects() {
        let cached = Snapshot(asOfMs: 1_700_000_000_000, sessions: [session("local/s-1", name: "kept")], machines: [], looseTerminals: [], workspaces: [], needsYou: [])
        let store = store(FakeHub(snapshot: cached))
        XCTAssertTrue(store.hasData)
        XCTAssertFalse(store.isLive, "cached data is shown faded, not as live")
        XCTAssertEqual(store.asOf, Date(timeIntervalSince1970: 1_700_000_000))
        XCTAssertEqual(store.snapshot.sessions.map(\.name), ["kept"])
    }

    func testTheTimeOfTheDataMovesWithoutASnapshot() async {
        let hub = FakeHub(snapshot: Snapshot(asOfMs: 1_700_000_000_000, sessions: [], machines: [], looseTerminals: [], workspaces: [], needsYou: []))
        let store = store(hub)
        hub.listener?.onLink(link: .connected(kex: "test", postQuantum: false))
        hub.confirmed = 1_700_000_600_000
        hub.listener?.onLink(link: .reconnecting)
        await flush()
        XCTAssertEqual(store.asOf, Date(timeIntervalSince1970: 1_700_000_600), "as of when the link dropped, not of the last change")
        XCTAssertEqual(store.pushedSnapshots, 0)
    }

    func testTheCacheIsSavedForTheBackgroundAndClosedBeforeAnotherHubTakesOver() {
        let old = FakeHub()
        let store = store(old)
        store.saveCache()
        XCTAssertEqual(old.cacheCalls, ["save"])
        var atTakeover: [String] = []
        store.attach(ssh: false) { _ in
            atTakeover = old.cacheCalls
            return FakeHub()
        }
        XCTAssertEqual(atTakeover, ["save", "close"], "the new hub can read the same file")
    }

    func testWritesAreOffUntilConnectedAndOffAgainWhenTheLinkDrops() async {
        let hub = FakeHub()
        let store = store(hub)
        XCTAssertFalse(store.canWrite)
        hub.listener?.onLink(link: .connected(kex: "test", postQuantum: false))
        await flush()
        XCTAssertTrue(store.canWrite)
        hub.listener?.onLink(link: .reconnecting)
        await flush()
        XCTAssertFalse(store.canWrite)
        XCTAssertFalse(store.isLive)
    }

    func testSnapshotsReplaceTheStateInTheOrderTheyArrive() async {
        let hub = FakeHub()
        let store = store(hub)
        hub.listener?.onSnapshot(snapshot: Snapshot(asOfMs: 1, sessions: [session("local/s-1", name: "first")], machines: [], looseTerminals: [], workspaces: [], needsYou: []))
        hub.listener?.onSnapshot(snapshot: Snapshot(asOfMs: 2, sessions: [session("local/s-1", name: "second")], machines: [], looseTerminals: [], workspaces: [], needsYou: []))
        await flush()
        XCTAssertEqual(store.snapshot.sessions.map(\.name), ["second"])
        XCTAssertEqual(store.snapshot.asOfMs, 2)
    }

    func testPullToRefreshReadsWhenLiveAndRetriesTheLinkWhenNot() async {
        let hub = FakeHub()
        let store = store(hub)
        await store.refresh()
        XCTAssertEqual(hub.refreshes, 0, "offline: read nothing")
        XCTAssertEqual(hub.wakes, 1, "offline: try the link again")
        hub.listener?.onLink(link: .connected(kex: "test", postQuantum: false))
        await flush()
        await store.refresh()
        XCTAssertEqual(hub.refreshes, 1)
        XCTAssertEqual(hub.wakes, 1)
    }

    func testAStoreWithoutAHubSaysSoAndNeverCrashes() async {
        let store = HubStore { _ in nil }
        XCTAssertFalse(store.hasHub)
        XCTAssertFalse(store.canWrite)
        await store.refresh()
        store.wake()
    }

    func testTheCapsuleSnapshotRulesFollowTheLink() async {
        let hub = FakeHub()
        let store = store(hub)
        for (link, live) in [(LinkState.connecting, false), (.reconnecting, false), (.offline(reason: "refused"), false), (.connected(kex: "k", postQuantum: true), true)] {
            hub.listener?.onLink(link: link)
            await flush()
            XCTAssertEqual(store.isLive, live, "\(link)")
        }
    }

    private let tap = Answer.terminal(terminal: "t1", seen: "Whichfirst?", picks: ["Two"], text: nil)

    private func item(_ id: String, question: String = "Which first?", answer: Answer? = nil, source: NeedsYouSource = .terminalQuestion) -> NeedsYouItem {
        NeedsYouItem(id: id, source: source, machine: "local", session: "local/s-1", title: "review", repo: "acme/api", terminal: "t1", agent: "claude", question: question,
            options: [NeedsYouOption(label: "One", detail: nil, answer: answer), NeedsYouOption(label: "Two", detail: nil, answer: answer)], header: nil, multi: false, other: false, atMs: 1)
    }

    private func ask(_ id: String) -> Ask {
        let question = AskQuestion(id: "q1", header: nil, question: "Which first?", options: [AskOption(label: "One", description: nil, recommended: false)], multi: false, other: true)
        return Ask(id: id, machine: "local", session: nil, sessionName: "review", agent: "claude", terminal: nil, body: nil, links: [], questions: [question], atMs: 1, end: nil)
    }

    func testAnAskAnsweredOnItsFeedCardLeavesNeedsYouAndKeepsItsDraftWhenItFails() async {
        let hub = FakeHub()
        var waiting = item("ask:local/ask-1", source: .ask)
        waiting.ask = ask("local/ask-1")
        let store = await connected(hub, items: [waiting])
        let onCard = ask("ask-1")
        store.draft(of: onCard).wrappedValue.reply = "Tomorrow"
        XCTAssertEqual(store.draft(of: waiting.ask!).wrappedValue.reply, "Tomorrow", "both screens have one draft")

        hub.answerError = .Failed(kind: "unanswered", message: "The hub did not answer.")
        await store.send(.askReply(id: "ask-1", text: "Tomorrow"), for: onCard)
        XCTAssertNotNil(store.answerFailure(onCard))
        XCTAssertEqual(store.draft(of: onCard).wrappedValue.reply, "Tomorrow")

        hub.answerError = nil
        await store.send(.askReply(id: "ask-1", text: "Tomorrow"), for: onCard)
        XCTAssertEqual(hub.answered, [.askReply(id: "ask-1", text: "Tomorrow")])
        XCTAssertTrue(store.isSending(onCard) && store.needsYou.isEmpty, "it cannot go twice while the hub still lists it")
        await store.send(.askReply(id: "ask-1", text: "Tomorrow"), for: onCard)
        XCTAssertEqual(hub.answered.count, 1)
        await push(hub, [])
        XCTAssertEqual(store.draft(of: onCard).wrappedValue, AskDraft())
    }

    private func push(_ hub: FakeHub, _ items: [NeedsYouItem]) async {
        hub.listener?.onSnapshot(snapshot: Snapshot(asOfMs: 1, sessions: [], machines: [], looseTerminals: [], workspaces: [], needsYou: items))
        await flush()
    }

    private func connected(_ hub: FakeHub, items: [NeedsYouItem]) async -> HubStore {
        let store = store(hub)
        hub.listener?.onLink(link: .connected(kex: "k", postQuantum: false))
        await push(hub, items)
        return store
    }

    func testAnAnsweredItemLeavesWithTheTapAndStaysAwayWhileTheHubStillHasIt() async {
        let hub = FakeHub()
        let one = item("terminal:t1", answer: tap)
        let store = await connected(hub, items: [one])
        XCTAssertEqual(store.needsYouCount, 1)
        hub.whileAnswering = { @MainActor in
            XCTAssertEqual(store.needsYouCount, 0, "before the hub said anything")
            hub.whileAnswering = nil
            await store.answer(one, option: 0)
        }
        await store.answer(one, option: 1)
        XCTAssertEqual(hub.answered, [tap], "a second tap sends nothing")
        await push(hub, [one])
        XCTAssertEqual(store.needsYouCount, 0, "a snapshot from before the answer does not bring it back")
        await push(hub, [])
        await push(hub, [one])
        XCTAssertEqual(store.needsYouCount, 1, "asked again after it was gone, it is a new question")
    }

    func testTheNextQuestionOfATerminalShowsThoughItHasTheSameId() async {
        let hub = FakeHub()
        let store = await connected(hub, items: [item("terminal:t1", answer: tap)])
        let next = item("terminal:t1", question: "And then?", answer: tap)
        hub.whileAnswering = { @MainActor in await self.push(hub, [next]) }
        await store.answer(store.needsYou[0], option: 1)
        XCTAssertEqual(store.needsYou, [next])
        hub.whileAnswering = nil
        await store.answer(next, option: 0)
        XCTAssertEqual(hub.answered.count, 2)
        XCTAssertTrue(store.needsYou.isEmpty)

        var dialog = item("terminal:t1", question: "Do you want to proceed?", answer: tap)
        dialog.seen = "lsDoyouwanttoproceed?"
        await push(hub, [dialog])
        await store.answer(dialog, option: 0)
        dialog.seen = "makeDoyouwanttoproceed?"
        await push(hub, [dialog])
        XCTAssertEqual(store.needsYou, [dialog], "the same words over another command are another question")
    }

    func testNothingIsSentWhileTheHubIsAwayAndNothingIsQueued() async {
        let hub = FakeHub()
        let one = item("terminal:t1", answer: tap)
        let store = await connected(hub, items: [one])
        hub.listener?.onLink(link: .reconnecting)
        await flush()
        await store.answer(one, option: 0)
        XCTAssertTrue(hub.answered.isEmpty)
        XCTAssertEqual(store.needsYouCount, 1)
        hub.listener?.onLink(link: .connected(kex: "k", postQuantum: false))
        await flush()
        XCTAssertTrue(hub.answered.isEmpty, "coming back sends nothing the person tapped while away")
    }

    func testAnOptionTheDaemonCannotAnswerSendsNothing() async {
        let hub = FakeHub()
        let one = item("request:a", source: .conversationQuestion)
        let store = await connected(hub, items: [one])
        await store.answer(one, option: 0)
        XCTAssertTrue(hub.answered.isEmpty)
        XCTAssertEqual(store.needsYouCount, 1)
    }

    func testAFailedAnswerBringsItsItemBackWithTheMessage() async {
        let hub = FakeHub()
        let one = item("terminal:t1", answer: tap)
        let store = await connected(hub, items: [one])
        hub.answerError = .Failed(kind: "internal", message: "boom")
        await store.answer(one, option: 0)
        XCTAssertEqual(store.needsYou, [one])
        XCTAssertEqual(store.answerFailure(one), "boom")

        let next = item("terminal:t1", question: "And then?", answer: tap)
        hub.answerError = .Failed(kind: "conflict", message: "The terminal asks something else now.")
        hub.whileAnswering = { @MainActor in await self.push(hub, [next]) }
        await store.answer(one, option: 0)
        XCTAssertEqual(store.needsYou, [next])
        XCTAssertEqual(store.answerFailure(next), "The terminal asks something else now.", "it says so on the question that is there now")
        XCTAssertEqual(hub.refreshes, 0)
    }

    func testAnAnswerThatFailsLateLeavesTheAnswerToTheNextQuestionAlone() async {
        let hub = FakeHub()
        let one = item("terminal:t1", answer: tap)
        let next = item("terminal:t1", question: "And then?", answer: tap)
        let store = await connected(hub, items: [one])
        hub.whileAnswering = { @MainActor in
            hub.whileAnswering = nil
            await self.push(hub, [next])
            await store.answer(next, option: 0)
            hub.answerError = .Failed(kind: "unanswered", message: "The hub did not answer.")
        }
        await store.answer(one, option: 0)
        XCTAssertEqual(hub.answered.count, 1)
        XCTAssertEqual(store.needsYou, [], "the next question is answered")
        XCTAssertNil(store.answerFailure(next))
    }

    func testAnAnswerThatFailsAfterALaterAnswerSaysNothingOnTheQuestionThatFollows() async {
        let hub = FakeHub()
        let one = item("terminal:t1", answer: tap)
        let next = item("terminal:t1", question: "And then?", answer: tap)
        let third = item("terminal:t1", question: "And last?", answer: tap)
        let store = await connected(hub, items: [one])
        hub.whileAnswering = { @MainActor in
            hub.whileAnswering = nil
            await self.push(hub, [next])
            await store.answer(next, option: 0)
            await self.push(hub, [third])
            hub.answerError = .Failed(kind: "unanswered", message: "The hub did not answer.")
        }
        await store.answer(one, option: 0)
        XCTAssertEqual(hub.answered.count, 1)
        XCTAssertEqual(store.needsYou, [third])
        XCTAssertNil(store.answerFailure(third), "nobody answered it")
    }

    func testTheLastOfTwoAnswersThatFailLateIsTheOneThatSaysWhy() async {
        let hub = FakeHub()
        let one = item("terminal:t1", answer: tap)
        let next = item("terminal:t1", question: "And then?", answer: tap)
        let third = item("terminal:t1", question: "And last?", answer: tap)
        let store = await connected(hub, items: [one])
        var later: Task<Void, Never>?
        var isLaterSent = false
        var mayLaterFail = false
        hub.whileAnswering = { @MainActor in
            hub.whileAnswering = { @MainActor in
                isLaterSent = true
                while !mayLaterFail { await Task.yield() }
            }
            await self.push(hub, [next])
            later = Task { @MainActor in await store.answer(next, option: 0) }
            while !isLaterSent { await Task.yield() }
            await self.push(hub, [third])
            hub.answerError = .Failed(kind: "unanswered", message: "first")
        }
        await store.answer(one, option: 0)
        XCTAssertNil(store.answerFailure(third), "the first answer was not the last one")
        hub.answerError = .Failed(kind: "unanswered", message: "second")
        mayLaterFail = true
        await later?.value
        XCTAssertEqual(store.answerFailure(third), "second")
    }

    func testAnAnswerThatFailsAfterTheHubWasReplacedSaysNothingOnTheNewOne() async {
        let hub = FakeHub()
        let one = item("terminal:t1", answer: tap)
        let store = await connected(hub, items: [one])
        hub.answerError = .Failed(kind: "unavailable", message: "gone")
        hub.whileAnswering = { @MainActor in
            store.attach(ssh: false) { _ in FakeHub(snapshot: Snapshot(asOfMs: 1, sessions: [], machines: [], looseTerminals: [], workspaces: [], needsYou: [one])) }
        }
        await store.answer(one, option: 0)
        XCTAssertEqual(store.needsYou, [one])
        XCTAssertNil(store.answerFailure(one))
    }

    func testAnAskAnsweredElsewhereStaysAwayAndIsReadAgain() async {
        let hub = FakeHub()
        let one = item("ask:a", answer: .ask(id: "a", options: ["One"], note: nil), source: .ask)
        let store = await connected(hub, items: [one])
        hub.answerError = .Failed(kind: "conflict", message: "answered already")
        await store.answer(one, option: 0)
        XCTAssertTrue(store.needsYou.isEmpty)
        XCTAssertEqual(hub.refreshes, 1, "it reads again to drop the item")
    }

    private func question(_ labels: [String], multi: Bool = false) -> NeedsYouItem {
        var question = item("terminal:t1", answer: multi ? nil : tap)
        question.options = labels.map { NeedsYouOption(label: $0, detail: nil, answer: multi ? nil : tap) }
        question.seen = "Whichfirst?"
        question.multi = multi
        return question
    }

    func testAnAnswerFromASurfaceWithFewerOptionsTakesTheQuestionAway() async {
        let hub = FakeHub()
        let four = question(["One", "Two", "Three", "Four"])
        let store = await connected(hub, items: [four])
        let shown = four.limited(to: [0, 1, 2])
        await store.answer(shown, option: 1)
        XCTAssertEqual(store.needsYouCount, 0, "it leaves with the tap")
        await push(hub, [four])
        await store.answer(shown, option: 1)
        XCTAssertEqual(hub.answered.count, 1, "a second tap sends nothing")
    }

    func testTheSameWordsAskedInALaterRoundAreAnotherQuestion() async {
        let hub = FakeHub()
        var one = question(["One", "Two"])
        let store = await connected(hub, items: [one])
        await store.answer(one, option: 0)
        one.round = 1
        await push(hub, [one])
        XCTAssertEqual(store.needsYou, [one])
    }

    func testAFailedAnswerKeepsWhatThePersonPickedAndTyped() async {
        let hub = FakeHub()
        let checks = question(["One", "Two", "Three"], multi: true)
        let store = await connected(hub, items: [checks])
        XCTAssertNil(store.answerDraft(checks))
        hub.answerError = .Failed(kind: "not_taken", message: "not taken")
        await store.answer(checks, picks: [0, 2], text: nil)
        XCTAssertEqual(store.answerDraft(checks), AnswerDraft(picks: [0, 2], text: nil))

        var next = checks
        next.question = "And then?"
        hub.whileAnswering = { @MainActor in await self.push(hub, [next]) }
        await store.answer(checks, picks: [1], text: nil)
        XCTAssertEqual(store.answerFailure(next), "not taken")
        XCTAssertNil(store.answerDraft(next), "the picks were for another question")
    }

    func testTypedWordsThatWereNotSentStayInSightWhenTheTerminalWaitsForWords() async {
        let hub = FakeHub()
        var one = question(["One", "Two"])
        one.other = true
        var typing = question(["One", "Two"])
        typing.options = typing.options.map { NeedsYouOption(label: $0.label, detail: nil, answer: nil) }
        let store = await connected(hub, items: [one])
        hub.answerError = .Failed(kind: "unanswered", message: "The hub did not answer.")
        hub.whileAnswering = { @MainActor in await self.push(hub, [typing]) }
        await store.answer(one, picks: [], text: "Neither")
        XCTAssertEqual(store.unsentWords(typing), "Neither")
        XCTAssertNil(store.unsentWords(one), "the field shows them")

        var filled = typing
        filled.options.append(NeedsYouOption(label: "Neither", detail: nil, answer: nil))
        await push(hub, [])
        await push(hub, [one])
        hub.whileAnswering = { @MainActor in await self.push(hub, [filled]) }
        await store.answer(one, picks: [], text: "Neither")
        XCTAssertEqual(store.unsentWords(filled), "Neither", "the words are in the terminal's row and were not sent")
    }

    func testTheMarksOfTheTreeLeaveWithTheTap() async {
        let hub = FakeHub()
        let one = question(["One", "Two"])
        let store = await connected(hub, items: [one])
        XCTAssertEqual(store.shownSnapshot.needsYou, [one])
        await store.answer(one, option: 0)
        XCTAssertEqual(store.shownSnapshot.needsYou, [])
    }

    func testTheReasonAnAnswerFailedShowsOverTheTerminalThoughNothingCanBeTapped() async {
        let hub = FakeHub()
        let one = question(["One", "Two"])
        var words = one
        words.options = []
        words.question = "Open the terminal to answer"
        words.seen = nil
        let store = await connected(hub, items: [words])
        XCTAssertEqual(store.docked([words], over: "t1"), [], "it would only cover the question itself")
        XCTAssertEqual(store.docked([words], over: "t2"), [words])
        await push(hub, [one])
        hub.answerError = .Failed(kind: "conflict", message: "The terminal asks something else now.")
        hub.whileAnswering = { @MainActor in await self.push(hub, [words]) }
        await store.answer(one, option: 0)
        XCTAssertEqual(store.docked([words], over: "t1"), [words])
    }

    func testOptionsThatAreCheckboxesAreNotListedAgainAsWords() {
        XCTAssertEqual(question(["One", "Two"], multi: true).unanswerable.map(\.label), [])
        var words = question(["One", "Two"])
        words.options = words.options.map { NeedsYouOption(label: $0.label, detail: nil, answer: nil) }
        XCTAssertEqual(words.unanswerable.map(\.label), ["One", "Two"])
    }
}
