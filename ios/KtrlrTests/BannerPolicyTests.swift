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
        location.onNeedsYou = true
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

    func testABurstShowsOnceWithTheCountOfTheRest() {
        var policy = primed()
        policy.update(input(items: [item("a"), item("b"), item("c")]))
        XCTAssertEqual(policy.current?.kind, .needsYou(itemID: "a"))
        XCTAssertEqual(policy.moreCount, 2)
        policy.dismiss(policy.current!.id)
        XCTAssertNil(policy.current, "the rest of the burst goes with the banner: Needs you has them")
        policy.update(input(items: [item("a"), item("b"), item("c")]))
        XCTAssertNil(policy.current, "and they stay seen")
    }

    func testWhatComesWhileABannerShowsJoinsItsCount() {
        var policy = primed()
        policy.update(input(items: [item("a")]))
        policy.update(input(items: [item("a"), item("b")]))
        XCTAssertEqual(policy.current?.kind, .needsYou(itemID: "a"), "the banner on screen stays")
        XCTAssertEqual(policy.moreCount, 1)
    }

    func testDismissingAQueuedBannerLeavesTheOneOnScreen() {
        var policy = primed()
        policy.update(input(items: [item("a"), item("b")]))
        policy.dismiss("needs:b")
        XCTAssertEqual(policy.queue.map(\.kind), [.needsYou(itemID: "a")])
    }

    func testAnAnsweredBannerTakesItsBurstWithIt() {
        var policy = primed()
        policy.update(input(items: [item("a"), item("b")]))
        policy.update(input(items: [item("b")]))
        XCTAssertNil(policy.current, "answered here or elsewhere, the burst is over")
    }

    func testAQueuedQuestionAnsweredElsewhereLeavesTheCount() {
        var policy = primed()
        policy.update(input(items: [item("a"), item("b"), item("c")]))
        policy.update(input(items: [item("a"), item("c")]))
        XCTAssertEqual(policy.current?.kind, .needsYou(itemID: "a"))
        XCTAssertEqual(policy.moreCount, 1)
    }

    func testTheBannerLeavesWhenThePersonGoesToAnotherScreen() {
        var policy = primed()
        policy.update(input(items: [item("a"), item("b")]))
        var location = BannerLocation()
        location.screen = 1
        policy.update(input(items: [item("a"), item("b")], at: location))
        XCTAssertNil(policy.current)
        policy.update(input(items: [item("a"), item("b"), item("c")], at: location))
        XCTAssertEqual(policy.current?.kind, .needsYou(itemID: "c"), "a question that comes after the move shows")
    }

    func testABannerLeavesSoonerThanItUsedToButVoiceOverKeepsItsTime() {
        let question = BannerEntry(kind: .needsYou(itemID: "a"))
        let finished = BannerEntry(kind: .finished(sessionID: "s1"))
        XCTAssertEqual(BannerPolicy.seconds(for: question, voiceOver: false), 8)
        XCTAssertEqual(BannerPolicy.seconds(for: finished, voiceOver: false), 4)
        XCTAssertEqual(BannerPolicy.seconds(for: question, voiceOver: true), 36, "VoiceOver reads it all first")
        XCTAssertGreaterThan(BannerPolicy.seconds(for: finished, voiceOver: true), BannerPolicy.seconds(for: finished, voiceOver: false))
    }

    @MainActor
    func testGoingToAnotherScreenOrTheSidebarMovesTheScreen() {
        let nav = AppNavigation()
        var seen = [nav.location.screen]
        nav.push(Place.inbox)
        seen.append(nav.location.screen)
        nav.showTree()
        seen.append(nav.location.screen)
        nav.openSidebar()
        seen.append(nav.location.screen)
        nav.closeSidebar()
        seen.append(nav.location.screen)
        XCTAssertEqual(Set(seen).count, seen.count, "each move is another screen: \(seen)")
        nav.closeSidebar()
        XCTAssertEqual(nav.location.screen, seen.last, "nothing moved")
    }

    func testTheBannerSitsUnderTheHeaderThatShowedLast() {
        var edges = BannerEdges()
        XCTAssertEqual(edges.top, 0)
        let tree = UUID(), page = UUID(), sidebar = UUID()
        edges.shown(tree, bottom: 48)
        edges.shown(page, bottom: 52)
        XCTAssertEqual(edges.top, 52, "a pushed page's header")
        edges.shown(sidebar, bottom: 49)
        XCTAssertEqual(edges.top, 49, "the sidebar over it")
        edges.moved(page, bottom: 90)
        XCTAssertEqual(edges.top, 49, "a header under the sidebar that grows does not take the banner back")
        edges.hidden(sidebar)
        XCTAssertEqual(edges.top, 90)
        edges.hidden(page)
        edges.shown(tree, bottom: 48)
        XCTAssertEqual(edges.top, 48, "back on the tree")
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
        location.onNeedsYou = true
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
