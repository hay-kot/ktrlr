import Foundation
import KtrlrCore
import XCTest

@testable import Ktrlr

/// A hub the test drives: it keeps the listener the store gave it and answers from what the test set.
final class FakeHub: HubClient, @unchecked Sendable {
    var listener: HubListener?
    var current: Snapshot
    var state: LinkState
    private(set) var wakes = 0
    private(set) var refreshes = 0

    init(snapshot: Snapshot = emptySnapshot, link: LinkState = .offline(reason: "not connected yet")) {
        current = snapshot
        state = link
    }

    func snapshot() -> Snapshot { current }
    func link() -> LinkState { state }
    func start() async {}
    func stop() async {}
    var refreshError: HubError?

    func refresh() async throws {
        refreshes += 1
        if let refreshError { throw refreshError }
    }
    func wake() { wakes += 1 }

    private(set) var networks: [NetworkKind] = []
    var route: UInt32?

    func setNetwork(network: NetworkKind) async { networks.append(network) }
    func routeInUse() -> UInt32? { route }

    var outcome = ConnectOutcome.unreachable(step: .tcp, message: "a fake does not connect")
    private(set) var connects = 0
    private(set) var disconnects = 0

    func connectAndRetry() async -> ConnectOutcome {
        connects += 1
        return outcome
    }

    func disconnect() async { disconnects += 1 }

    private(set) var answered: [Answer] = []
    var answerError: HubError?

    var phones = PushPhones(relay: "https://relay.example/push", phones: [])
    var pushError: HubError?
    var unregisterError: HubError?
    private(set) var pushLists = 0
    private(set) var pushRegistered: [(device: String, name: String, handle: String, relay: String, key: Data, showQuestion: Bool)] = []
    private(set) var pushUnregistered: [String] = []
    private(set) var seen: [PushTarget] = []
    var onPushUnregister: (@Sendable () async -> Void)?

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
    var unread: UnreadNeeds? = UnreadNeeds(ids: [], withoutItem: 0)

    func unreadNeeds() async throws -> UnreadNeeds {
        guard let unread else { throw HubError.Failed(kind: "unavailable", message: "the hub did not answer") }
        return unread
    }

    func answer(answer: Answer) async throws {
        if let answerError { throw answerError }
        answered.append(answer)
    }

    func openTerminal(address: String, cols: UInt16, rows: UInt16, palette: TermPalette, listener: TerminalListener) async throws -> Terminal {
        throw HubError.Failed(kind: "unavailable", message: "a fake has no terminals")
    }

    func openConversation(session: String, agent: String, listener: ConversationListener) async throws -> Conversation {
        throw HubError.Failed(kind: "unavailable", message: "a fake has no conversations")
    }

    var choices: [String: NewSessionChoices] = [:]
    var defaultAgent: String?
    var createResult: Result<CreatedSession, HubError> = .failure(.Failed(kind: "unavailable", message: "a fake creates nothing"))
    var failure: String?
    private(set) var created: [NewSessionForm] = []

    func newSessionChoices(machine: String) async throws -> NewSessionChoices {
        guard let choices = choices[machine] else { throw HubError.Failed(kind: "unavailable", message: "\(machine) did not answer") }
        return choices
    }

    var past = PastConversations(agent: "Claude", conversations: [], note: nil)
    private(set) var pastAsked: [(form: NewSessionForm, query: String)] = []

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

    var folders: [String: NewTerminalFolders] = [:]
    var startResult: Result<StartedTerminal, HubError> = .failure(.Failed(kind: "unavailable", message: "a fake starts nothing"))
    private(set) var startedTerminals: [[String?]] = []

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

    private(set) var lifecycleCalls: [LifecycleCall] = []
    var risk = RecycleRisk(owned: true, branch: "main", dirty: [], unpushed: [], reason: nil)
    var recycleOutcome = RecycleOutcome.recycled
    var lifecycleError: HubError?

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

    private func item(_ id: String, answer: Answer? = .terminalDigit(terminal: "t1", digit: 2)) -> NeedsYouItem {
        NeedsYouItem(id: id, source: .terminalQuestion, machine: "local", session: "local/s-1", title: "review", repo: "acme/api", terminal: "t1", agent: "claude", question: "Which first?",
            options: [NeedsYouOption(label: "One", detail: nil, answer: answer), NeedsYouOption(label: "Two", detail: nil, answer: answer)], header: nil, multi: false, other: false, atMs: 1)
    }

    private func connected(_ hub: FakeHub, items: [NeedsYouItem]) async -> HubStore {
        let store = store(hub)
        hub.listener?.onLink(link: .connected(kex: "k", postQuantum: false))
        hub.listener?.onSnapshot(snapshot: Snapshot(asOfMs: 1, sessions: [], machines: [], looseTerminals: [], workspaces: [], needsYou: items))
        await flush()
        return store
    }

    func testAnAnswerIsSentOnceAndShowsAsSentUntilTheItemGoes() async {
        let hub = FakeHub()
        let one = item("terminal:t1")
        let store = await connected(hub, items: [one])
        XCTAssertEqual(store.needsYou.count, 1)
        await store.answer(one, option: 1)
        XCTAssertEqual(hub.answered, [.terminalDigit(terminal: "t1", digit: 2)])
        XCTAssertEqual(store.answerStates["terminal:t1"], .sent(option: 1))
        hub.listener?.onSnapshot(snapshot: Snapshot(asOfMs: 2, sessions: [], machines: [], looseTerminals: [], workspaces: [], needsYou: []))
        await flush()
        XCTAssertTrue(store.answerStates.isEmpty, "the state goes with the item")
    }

    func testNothingIsSentWhileTheHubIsAwayAndNothingIsQueued() async {
        let hub = FakeHub()
        let one = item("terminal:t1")
        let store = await connected(hub, items: [one])
        hub.listener?.onLink(link: .reconnecting)
        await flush()
        await store.answer(one, option: 0)
        XCTAssertTrue(hub.answered.isEmpty)
        hub.listener?.onLink(link: .connected(kex: "k", postQuantum: false))
        await flush()
        XCTAssertTrue(hub.answered.isEmpty, "coming back sends nothing the person tapped while away")
    }

    func testAnOptionTheDaemonCannotAnswerSendsNothing() async {
        let hub = FakeHub()
        let one = item("ask:a", answer: nil)
        let store = await connected(hub, items: [one])
        await store.answer(one, option: 0)
        XCTAssertTrue(hub.answered.isEmpty)
        XCTAssertNil(store.answerStates["ask:a"])
    }

    func testAFailedAnswerKeepsItsMessageAndAnsweredElsewhereReadsAgain() async {
        let hub = FakeHub()
        let one = item("terminal:t1")
        let store = await connected(hub, items: [one])
        hub.answerError = .Failed(kind: "internal", message: "boom")
        await store.answer(one, option: 0)
        XCTAssertEqual(store.answerStates["terminal:t1"], .failed(option: 0, message: "boom"))
        hub.answerError = .Failed(kind: "conflict", message: "answered already")
        await store.answer(one, option: 0)
        XCTAssertEqual(store.answerStates["terminal:t1"], .elsewhere)
        XCTAssertEqual(hub.refreshes, 1, "it reads again to drop the item")
    }
}
