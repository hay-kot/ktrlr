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
    func refresh() async throws { refreshes += 1 }
    func wake() { wakes += 1 }

    func openTerminal(address: String, cols: UInt16, rows: UInt16, listener: TerminalListener) async throws -> Terminal {
        throw HubError.Failed(kind: "unavailable", message: "a fake has no terminals")
    }
}

let emptySnapshot = Snapshot(asOfMs: 0, sessions: [], machines: [], looseTerminals: [])

func session(_ id: String, name: String, status: String? = nil, repo: String = "acme/api", machine: String = "local", tags: [String] = [], stale: Bool = false) -> Session {
    Session(id: id, name: name, machine: machine, kind: "code", state: "active", status: status, repo: repo, workspace: nil, branch: nil, tags: tags, terminals: [], pr: nil, updatedMs: 0, stale: stale)
}

@MainActor
final class HubStoreTests: XCTestCase {
    /// The relay hands callbacks to the main queue; one more block behind them means they have all run.
    private func flush() async {
        await withCheckedContinuation { continuation in
            DispatchQueue.main.async { continuation.resume() }
        }
    }

    private func store(_ hub: FakeHub) -> HubStore {
        HubStore { listener in
            hub.listener = listener
            return hub
        }
    }

    func testAColdStartShowsTheCachedSnapshotAsStaleUntilTheHubConnects() {
        let cached = Snapshot(asOfMs: 1_700_000_000_000, sessions: [session("local/s-1", name: "kept")], machines: [], looseTerminals: [])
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
        hub.listener?.onSnapshot(snapshot: Snapshot(asOfMs: 1, sessions: [session("local/s-1", name: "first")], machines: [], looseTerminals: []))
        hub.listener?.onSnapshot(snapshot: Snapshot(asOfMs: 2, sessions: [session("local/s-1", name: "second")], machines: [], looseTerminals: []))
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
}
