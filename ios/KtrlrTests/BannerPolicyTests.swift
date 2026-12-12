import XCTest

@testable import Ktrlr

final class BannerPolicyTests: XCTestCase {
    private func item(_ id: String, session: String? = nil, terminal: String? = nil) -> BannerItem {
        BannerItem(id: id, session: session, terminal: terminal)
    }

    private func session(_ id: String, _ status: String?, stale: Bool = false) -> BannerSession {
        BannerSession(id: id, status: status, stale: stale)
    }

    private func input(live: Bool = true, items: [BannerItem] = [], sessions: [BannerSession] = [], at location: BannerLocation = BannerLocation()) -> BannerInput {
        BannerInput(hasLiveData: live, items: items, sessions: sessions, location: location)
    }

    private func primed(items: [BannerItem] = [], sessions: [BannerSession] = []) -> BannerPolicy {
        var policy = BannerPolicy()
        policy.update(input(items: items, sessions: sessions))
        return policy
    }

    func testTheFirstLiveSnapshotOnlySetsTheBaseline() {
        var policy = BannerPolicy()
        policy.update(input(items: [item("a", session: "s1")]))
        XCTAssertNil(policy.current)
        policy.update(input(items: [item("a", session: "s1")]))
        XCTAssertNil(policy.current, "an item met on the first load stays seen")
    }

    func testTheCachedSnapshotIsNotALoad() {
        var policy = BannerPolicy()
        policy.update(input(live: false, items: [item("old")]))
        policy.update(input(items: [item("old"), item("fresh")]))
        XCTAssertNil(policy.current, "the first live snapshot is the baseline, however the cache read")
        policy.update(input(items: [item("old"), item("fresh"), item("new")]))
        XCTAssertEqual(policy.current?.kind, .needsYou(itemID: "new"))
    }

    func testANewItemShowsOnceAndStaysSeenAfterItIsDismissed() {
        var policy = primed(items: [item("a")])
        let next = input(items: [item("a"), item("b", session: "s2")])
        policy.update(next)
        XCTAssertEqual(policy.current?.kind, .needsYou(itemID: "b"))
        policy.dismiss(policy.current!.id)
        policy.update(next)
        XCTAssertNil(policy.current, "a dismissed banner does not come back while its item stays")
    }

    func testAnItemThatLeavesAndComesBackIsNewAgain() {
        var policy = primed(items: [item("a")])
        policy.update(input(items: []))
        policy.update(input(items: [item("a")]))
        XCTAssertEqual(policy.current?.kind, .needsYou(itemID: "a"))
    }

    func testNothingShowsWhileThePersonIsOnTheNeedsYouTab() {
        var policy = primed()
        var location = BannerLocation()
        location.onNeedsYouTab = true
        policy.update(input(items: [item("a", session: "s1")], at: location))
        XCTAssertNil(policy.current)
        policy.update(input(items: [item("a", session: "s1")]))
        XCTAssertNil(policy.current, "an item the person saw there is seen")
    }

    func testNothingShowsForTheSessionOrTerminalOnScreen() {
        var policy = primed()
        var location = BannerLocation()
        location.session = "s1"
        location.terminal = "t9"
        policy.update(input(items: [item("a", session: "s1"), item("b", terminal: "t9"), item("c", session: "s2", terminal: "t2")], at: location))
        XCTAssertEqual(policy.queue.map(\.kind), [.needsYou(itemID: "c")])
    }

    func testAnItemWithNoSessionShowsAnywhereButTheNeedsYouTab() {
        var policy = primed()
        var location = BannerLocation()
        location.session = "s1"
        policy.update(input(items: [item("ask:1")], at: location))
        XCTAssertEqual(policy.current?.kind, .needsYou(itemID: "ask:1"))
    }

    func testSeveralItemsQueueOldestFirstAndCountTheRest() {
        var policy = primed()
        policy.update(input(items: [item("a"), item("b"), item("c")]))
        XCTAssertEqual(policy.current?.kind, .needsYou(itemID: "a"))
        XCTAssertEqual(policy.moreCount, 2)
        policy.dismiss(policy.current!.id)
        XCTAssertEqual(policy.current?.kind, .needsYou(itemID: "b"))
        XCTAssertEqual(policy.moreCount, 1)
    }

    func testAQueuedBannerGoesWhenItsItemIsAnsweredElsewhere() {
        var policy = primed()
        policy.update(input(items: [item("a"), item("b")]))
        policy.update(input(items: [item("b")]))
        XCTAssertEqual(policy.queue.map(\.kind), [.needsYou(itemID: "b")])
    }

    func testAQueuedBannerGoesWhenThePersonOpensItsSession() {
        var policy = primed()
        policy.update(input(items: [item("a", session: "s1")]))
        var location = BannerLocation()
        location.session = "s1"
        policy.update(input(items: [item("a", session: "s1")], at: location))
        XCTAssertNil(policy.current)
    }

    func testAFinishedTurnShowsOnWorkingToIdleOrDone() {
        for end in ["idle", "done"] {
            var policy = primed(sessions: [session("s1", "working")])
            policy.update(input(sessions: [session("s1", end)]))
            XCTAssertEqual(policy.current?.kind, .finished(sessionID: "s1"), end)
        }
    }

    func testOtherTransitionsAreNotAFinishedTurn() {
        var policy = primed(sessions: [session("s1", "idle"), session("s2", "blocked"), session("s3", "working")])
        policy.update(input(sessions: [session("s1", "working"), session("s2", "idle"), session("s3", "blocked")]))
        XCTAssertNil(policy.current, "idle to working, blocked to idle and working to blocked are not a turn that ended")
    }

    func testASessionThatStartsIdleIsNotFinished() {
        var policy = primed()
        policy.update(input(sessions: [session("s1", "idle")]))
        XCTAssertNil(policy.current)
    }

    func testNoFinishedBannerForTheSessionOnScreen() {
        var policy = primed(sessions: [session("s1", "working")])
        var location = BannerLocation()
        location.session = "s1"
        policy.update(input(sessions: [session("s1", "idle")], at: location))
        XCTAssertNil(policy.current)
    }

    func testAFinishedBannerShowsOnTheNeedsYouTab() {
        var policy = primed(sessions: [session("s1", "working")])
        var location = BannerLocation()
        location.onNeedsYouTab = true
        policy.update(input(sessions: [session("s1", "idle")], at: location))
        XCTAssertEqual(policy.current?.kind, .finished(sessionID: "s1"))
    }

    func testNoFinishedBannerForAStaleSessionOrOneThatNowAsksSomething() {
        var policy = primed(sessions: [session("s1", "working"), session("s2", "working")])
        policy.update(input(items: [item("a", session: "s2")], sessions: [session("s1", "idle", stale: true), session("s2", "idle")]))
        XCTAssertEqual(policy.queue.map(\.kind), [.needsYou(itemID: "a")])
    }

    func testAQuestionComesBeforeAFinishedTurnAndTheCountSkipsFinishedOnes() {
        var policy = primed(sessions: [session("s1", "working")])
        policy.update(input(sessions: [session("s1", "idle")]))
        XCTAssertEqual(policy.current?.kind, .finished(sessionID: "s1"))
        policy.update(input(items: [item("a"), item("b")], sessions: [session("s1", "idle")]))
        XCTAssertEqual(policy.current?.kind, .needsYou(itemID: "a"))
        XCTAssertEqual(policy.moreCount, 1)
    }

    func testAFinishedBannerGoesWhenTheSessionWorksAgain() {
        var policy = primed(sessions: [session("s1", "working")])
        policy.update(input(sessions: [session("s1", "idle")]))
        policy.update(input(sessions: [session("s1", "working")]))
        XCTAssertNil(policy.current)
    }

    func testOnlyTheLatestFinishedTurnsQueue() {
        let ids = (1...5).map { "s\($0)" }
        var policy = primed(sessions: ids.map { session($0, "working") })
        policy.update(input(sessions: ids.map { session($0, "idle") }))
        XCTAssertEqual(policy.queue.count, BannerPolicy.finishedLimit)
        XCTAssertEqual(policy.queue.last?.kind, .finished(sessionID: "s5"))
    }

    func testNothingChangesWithoutLiveData() {
        var policy = primed(items: [item("a")], sessions: [session("s1", "working")])
        policy.update(input(live: false, items: [item("a"), item("b")], sessions: [session("s1", "idle")]))
        XCTAssertNil(policy.current)
        policy.update(input(items: [item("a"), item("b")], sessions: [session("s1", "idle")]))
        XCTAssertEqual(policy.queue.map(\.kind), [.needsYou(itemID: "b"), .finished(sessionID: "s1")])
    }
}
