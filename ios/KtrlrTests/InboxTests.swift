import KtrlrCore
import SwiftUI
import XCTest

@testable import Ktrlr

/// The Inbox: how feeds and cards are grouped, when a feed counts as read, what an action without a hub says, and every screen drawn in
/// dark, light and at a large text size. The pictures are written only when INBOX_SNAPSHOTS names a folder (pass it as
/// TEST_RUNNER_INBOX_SNAPSHOTS).
@MainActor
final class InboxTests: XCTestCase {
    private func feed(_ id: String, _ name: String, folders: [String] = [], unread: UInt64 = 0, stale: Bool = false, cards: String = "full") -> Feed {
        Feed(id: id, machine: id.machinePart, name: name, folders: folders, unread: unread, notify: "urgent", cards: cards, stale: stale)
    }

    private func card(_ kind: String, _ title: String, hoursAgo: Double = 1, change: (inout Card) -> Void = { _ in }) -> Card {
        var card = Card(
            id: "local/\(title)", kind: kind, title: title, url: nil, level: "info", urgent: false, atMs: Int64((Date().timeIntervalSince1970 - hoursAgo * 3600) * 1000), unread: false, wasUnread: false, lead: ["chart": "Chart", "image": "Image", "pr": "Pull request", "release": "Release"][kind, default: "Note"],
            excerpt: "", showAll: nil, short: "", body: "", highlights: [], facts: nil, chart: nil, picture: nil, listPicture: nil, alt: "", digest: "", archived: nil)
        change(&card)
        return card
    }

    private var feeds: [Feed] {
        [
            feed("local/1", "Pull requests", unread: 2), feed("local/2", "Releases", folders: ["Recipes"]), feed("local/3", "Numbers", folders: ["Recipes"], unread: 120),
            feed("forge/4", "A feed whose name is long enough to need a second line on a phone"), feed("attic/5", "Attic sensors", stale: true),
        ]
    }

    private static let chart = """
        {"title": "Search p95", "unit": "ms", "start": 1796744400, "step": 300, "fill": "area",
         "series": [{"name": "Recipes", "values": [180, 190, 182, null, 240, 560, 640, 622]}, {"name": "Pantry", "values": [90, 95, 99, 120, 140, 160, 150, 155]}],
         "thresholds": [{"value": 400, "label": "limit"}]}
        """
    private static let bars = """
        {"title": "Cooked this week", "kind": "bar", "orientation": "horizontal", "categories": ["Lemon orzo with peas", "Black bean tacos", "Stew"], "series": [{"name": "Times", "values": [4, 7, 2]}]}
        """
    private static let figures = """
        {"title": "Today", "kind": "stat", "series": [{"name": "Visits", "values": [310, 420, 380, 905]}, {"name": "Sign ups", "values": [12, 18]}]}
        """

    private var cards: [Card] {
        [
            card("note", "The nightly backup did not finish") {
                $0.lead = "Problem"
                $0.level = "error"
                $0.urgent = true
                $0.unread = true
                $0.wasUnread = true
                $0.excerpt = "The disk is full: **212 of 214 GB**."
                $0.short = "The disk is full: 212 of 214 GB. Old photo copies take 96 GB of it, and the backup folder takes 61 GB."
                $0.body = "The disk is full: **212 of 214 GB**.\n\nOld photo copies take 96 GB of it."
                $0.showAll = "Show all, 30 more lines"
            },
            card("pr", "Import a recipe from a link", hoursAgo: 2) {
                $0.lead = "Pull request"
                $0.facts = CardFacts(state: "open", place: "acme/recipes #214", ci: "failing", review: "approved", additions: 148, deletions: 23, branch: "feat/import", labels: ["import"])
            },
            card("release", "v2.14.0 is live", hoursAgo: 3) {
                $0.level = "success"
                $0.lead = "Release \u{00b7} v2.14.0"
                $0.highlights = ["Import a recipe from a link", "Photos load four times faster"]
            },
            card("chart", "Search is slow", hoursAgo: 4) { $0.chart = Self.chart },
            card("chart", "What people cooked", hoursAgo: 5) { $0.chart = Self.bars },
            card("chart", "Today in numbers", hoursAgo: 6) { $0.chart = Self.figures },
            card("image", "The new pricing page", hoursAgo: 30) {
                $0.picture = Picture(widest: 340, shape: 1.6)
                $0.listPicture = Picture(widest: 272, shape: 1.6)
                $0.alt = "Three plans"
            },
            card("note", "The weekly export finished", hoursAgo: 31) {
                $0.lead = "Done"
                $0.level = "success"
                $0.urgent = true
                $0.unread = true
                $0.wasUnread = true
            },
            card("note", "Rotate the deploy key before Friday", hoursAgo: 32) { 
                $0.excerpt = "The old one stops working on Saturday."
                $0.short = $0.excerpt
            },
        ]
    }

    private func view(_ cards: [Card], archived: [Card]? = nil, isLoaded: Bool = true, problem: String? = nil) -> FeedView {
        FeedView(open: CardList(cards: cards, hasMore: false, isLoaded: isLoaded), archived: CardList(cards: archived ?? [], hasMore: false, isLoaded: archived != nil), problem: problem, isCurrent: true)
    }

    private func hub(link: LinkState = .connected(kex: "x", postQuantum: false)) -> FakeHub {
        var snapshot = Snapshot(asOfMs: 1, sessions: [], machines: [machine("local"), machine("forge"), machine("attic", link: "offline")], looseTerminals: [], workspaces: [], needsYou: [])
        snapshot.feeds = feeds
        return FakeHub(snapshot: snapshot, link: link)
    }

    // MARK: Grouping

    func testFeedsGroupByMachineAndFolderInTheOrderOfTheCore() {
        let groups = FeedGroup.of(feeds)
        XCTAssertEqual(groups.map(\.machine), ["local", "local", "forge", "attic"])
        XCTAssertEqual(groups.map { $0.feeds.count }, [1, 2, 1, 1])
        XCTAssertEqual(groups.map(\.startsMachine), [true, false, true, true])
        XCTAssertEqual(groups.map(\.isStale), [false, false, false, true])
    }

    func testCardsSitUnderTheirDayInOrder() {
        let noon = Date(timeIntervalSince1970: 1_796_731_200)
        let titles = ["a", "b", "c"]
        let cards = zip(titles, [1.0, 2, 30]).map { title, hours in card("note", title) { $0.atMs = Int64((noon.timeIntervalSince1970 - hours * 3600) * 1000) } }
        let days = CardDayGroup.of(cards, now: noon, zone: TimeZone(secondsFromGMT: 0)!)
        XCTAssertEqual(days.map(\.label), ["Today", "Yesterday"])
        XCTAssertEqual(days.map { $0.cards.map(\.title) }, [["a", "b"], ["c"]])
    }

    func testTheSidebarCountsTheUnreadCardsOfEveryFeed() {
        XCTAssertEqual(hub().makeStore().unreadCards, 122)
    }

    // MARK: Reading

    func testTheArchiveIsReadWhileOlderCardsStillCome() async throws {
        let hub = hub()
        let model = FeedModel()
        await model.open("local/1", hub: hub.makeStore())
        let feed = try XCTUnwrap(hub.openedFeeds.first)
        feed.holdsMore = true
        let older = Task { await model.readMore(archived: false) }
        while feed.more.isEmpty { await Task.yield() }
        await model.readMore(archived: false)
        XCTAssertEqual(feed.more, [false], "one read at a time of the same list")
        let archive = Task { await model.readMore(archived: true) }
        while feed.more.count < 2 { await Task.yield() }
        XCTAssertEqual(feed.more, [false, true])
        feed.holdsMore = false
        await older.value
        await archive.value
    }

    func testAPushOfTheCoreReachesTheScreen() async throws {
        let hub = hub()
        let model = FeedModel()
        await model.open("local/1", hub: hub.makeStore())
        try XCTUnwrap(hub.openedFeeds.first).listener.onFeed(view: view(cards))
        await flush()
        XCTAssertEqual(model.view.open.cards.count, cards.count)
    }

    func testACardIsReadOnceItWentOffTheTopAndNotWhenItWasNeverOnTheScreen() {
        func cards(_ ids: [String], changed: [String: Int64] = [:]) -> [Card] {
            ids.map { id in card("note", id) { $0.id = id; $0.atMs = changed[id] ?? 1 } }
        }
        func sight(_ spot: ReadingPlace.Spot, _ change: Int64 = 1) -> ReadingPlace.Sight { .init(spot: spot, change: change) }
        let feed = cards(["new", "a", "b", "c", "d"])
        var place = ReadingPlace()
        for id in ["a", "b", "c"] { place.place(id, at: sight(.onScreen)) }
        XCTAssertEqual(place.takePassed(in: feed), [], "the first card on the screen is not passed, and one that came in above it neither")
        place.place("a", at: sight(.above))
        XCTAssertEqual(place.takePassed(in: cards(["a", "new", "b", "c", "d"], changed: ["a": 2])), [], "it changed above the screen, where nobody saw it")
        XCTAssertEqual(place.takePassed(in: feed), ["a"])
        XCTAssertEqual(place.takePassed(in: feed), [], "a pass counts once, so an unread from another device stays")
        // A fast scroll takes rows away before they say where they are.
        place.place("d", at: sight(.onScreen))
        place.leave("b")
        place.leave("c")
        XCTAssertEqual(place.takePassed(in: feed), ["b", "c"])

        for id in ["c", "d"] { place.leave(id) }
        XCTAssertEqual(place.takePassed(in: feed), [], "an opened card covers the feed")
        place.comeBack("c")
        place.comeBack("d")
        XCTAssertEqual(place.takePassed(in: feed), [], "back from it, the cards that show are not passed")
        place.leave("c")
        XCTAssertEqual(place.takePassed(in: feed), ["c"], "a card that was on the screen again can be passed again")
    }

    func testADayAndASwipeMarkTheirCards() async throws {
        let hub = hub()
        let model = FeedModel()
        await model.open("local/1", hub: hub.makeStore())
        let feed = try XCTUnwrap(hub.openedFeeds.first)
        try await model.mark([cards[0], cards[1]], read: true)
        try await model.mark([cards[1]], read: false)
        XCTAssertEqual(feed.marks, [cards[0].id: true, cards[1].id: false])
    }

    // MARK: Actions

    func testAnArchivedCardCanBeUndoneAndOneThatFailedHasNothingToUndo() async {
        let hub = hub()
        let store = hub.makeStore()
        let actions = FeedActions()
        actions.archive(cards[0], hub: store)
        while actions.archivedLast == nil { await Task.yield() }
        actions.undoArchive(hub: store)
        XCTAssertNil(actions.archivedLast)
        while hub.feedCalls.count < 2 { await Task.yield() }
        XCTAssertEqual(hub.feedCalls, [.archive(cards[0].id, true), .archive(cards[0].id, false)])
        hub.feedError = .Failed(kind: "unavailable", message: "attic cannot be reached")
        actions.archive(cards[1], hub: store)
        while actions.failure == nil { await Task.yield() }
        XCTAssertNil(actions.archivedLast)
    }

    func testAnActionWithoutAHubSaysSoAndSendsNothing() async throws {
        let hub = hub(link: .offline(reason: "away"))
        let store = hub.makeStore()
        let actions = FeedActions()
        actions.archive(cards[0], hub: store)
        while actions.failure == nil { await Task.yield() }
        XCTAssertEqual(actions.failure?.title, "Couldn't archive the card")
        XCTAssertEqual(actions.failure?.message, "The hub is not connected.")
        actions.failure = nil
        actions.setNotify("muted", of: feeds[0], hub: store)
        while actions.failure == nil { await Task.yield() }
        XCTAssertEqual(hub.feedCalls, [], "nothing waits for the link")
    }

    func testAnArchivedCardIsBroughtBackAndAFailureCanBeTriedAgain() async throws {
        let hub = hub()
        hub.feedError = .Failed(kind: "unavailable", message: "attic cannot be reached")
        let store = hub.makeStore()
        let actions = FeedActions()
        let archived = card("note", "Old") { $0.archived = "Archived" }
        actions.archive(archived, hub: store)
        while actions.failure == nil { await Task.yield() }
        hub.feedError = nil
        let retry = try XCTUnwrap(actions.failure).retry
        actions.failure = nil
        retry()
        while hub.feedCalls.count < 2 { await Task.yield() }
        XCTAssertEqual(hub.feedCalls, [.archive(archived.id, false), .archive(archived.id, false)])
    }

    // MARK: Words

    func testACardIsSpokenWithWhatItShows() {
        XCTAssertEqual(cards[0].spoken(isShort: false), "Unread, Problem, Urgent, The nightly backup did not finish, The disk is full: 212 of 214 GB.")
        XCTAssertTrue(cards[0].spoken(isShort: false, isWhole: true).hasSuffix("Old photo copies take 96 GB of it."), "Show all is heard too")
        XCTAssertTrue(cards[0].spoken(isShort: true).hasSuffix("the backup folder takes 61 GB."))
        XCTAssertEqual(cards[1].spoken(isShort: false), "Import a recipe from a link, Pull request, Open, acme/recipes #214, CI failing, Approved")
        XCTAssertTrue(cards[3].spoken(isShort: false).contains(", last "), "a chart says where its lines end: \(cards[3].spoken(isShort: false))")
        XCTAssertTrue(cards[5].spoken(isShort: false).hasSuffix("Visits, 905. Sign ups, 18"), cards[5].spoken(isShort: false))
    }

    func testAChartSaysItsTimeOnTheClockOfItsOwnDay() throws {
        let data = #"{"title": "Visits", "kind": "stat", "as_of": "2026-10-20T10:00Z", "series": [{"name": "All", "values": [1, 2]}]}"#
        XCTAssertEqual(try XCTUnwrap(ChartCard.of(data, zone: XCTUnwrap(TimeZone(identifier: "Europe/Oslo")))).asOf, "As of 12:00", "summer time then, also when read in winter")
    }

    // MARK: Pictures

    private struct Look {
        let name: String
        let theme: Theme
        var type = DynamicTypeSize.large
    }

    private let looks = [Look(name: "dark", theme: .hive), Look(name: "light", theme: .hiveLight), Look(name: "large", theme: .hive, type: .accessibility2)]

    private func drawAll(_ name: String, hub: FakeHub, height: CGFloat = 874, @ViewBuilder _ screen: () -> some View) {
        for look in looks {
            let view = NavigationStack { screen() }
                .environment(hub.makeStore()).environment(AppNavigation()).environment(CardPictures()).environment(FeedActions())
                .environment(DeviceManager(store: DeviceStore(url: FileManager.default.temporaryDirectory.appendingPathComponent("inbox-\(UUID().uuidString).json"))))
                .environment(\.theme, look.theme).dynamicTypeSize(look.type).tint(look.theme.color("accent"))
            let drawn = draw(view, in: CGSize(width: 402, height: height), fitted: false, settle: 0.2, style: look.theme.isLight ? .light : .dark, folder: "INBOX_SNAPSHOTS", name: "\(name)-\(look.name)")
            drawn.window.isHidden = true
        }
    }

    func testACardIsNeverWiderThanThePhoneAtTheLargestText() {
        let archived = card("note", "The nightly backup did not finish") {
            $0.level = "error"
            $0.urgent = true
            $0.archived = "Archived"
            $0.lead = "Problem"
        }
        for card in cards + [archived] {
            let row = CardRow(card: card).environment(AppNavigation()).environment(CardPictures()).environment(hub().makeStore())
                .environment(\.theme, .hive).dynamicTypeSize(.accessibility5)
            let size = UIHostingController(rootView: row).sizeThatFits(in: CGSize(width: 375, height: CGFloat.greatestFiniteMagnitude))
            XCTAssertLessThanOrEqual(size.width, 375, card.title)
        }
    }

    func testACardShowsItsWholeTextAtEveryTextSize() {
        func release(_ words: String) -> Card {
            card("release", "v2.14.0 is live") {
                $0.level = "success"
                $0.lead = "Release \u{00b7} v2.14.0"
                $0.highlights = [words]
                $0.excerpt = words
                $0.body = words
            }
        }
        let long = release("Import a recipe from a link, also when the page behind it has no recipe data of its own")
        let short = release("Import")
        for type in DynamicTypeSize.allCases {
            func height(_ view: some View, offered: CGFloat = .greatestFiniteMagnitude) -> CGFloat {
                let sized = view.environment(AppNavigation()).environment(CardPictures()).environment(hub().makeStore()).environment(\.theme, .hive).dynamicTypeSize(type)
                return UIHostingController(rootView: sized).sizeThatFits(in: CGSize(width: 375, height: offered)).height
            }
            func opened(_ card: Card) -> CardDetail {
                CardDetail(card: card, view: CardView(card: card, updates: [], isLoaded: true, pull: nil, pullProblem: nil, problem: nil))
            }
            let bullet = height(CardHighlights(points: long.highlights)) - height(CardHighlights(points: short.highlights))
            XCTAssertGreaterThan(bullet, 0, "the bullet wraps at \(type)")
            XCTAssertGreaterThan(height(CardRow(card: long)) - height(CardRow(card: short)), bullet, "the bullet and the text wrap in the feed at \(type)")
            XCTAssertGreaterThan(height(opened(long)) - height(opened(short)), bullet, "the bullet and the text wrap in the opened card at \(type)")
            XCTAssertEqual(height(CardRow(card: long), offered: 1), height(CardRow(card: long)), accuracy: 0.5, "the feed's list cannot squeeze the card at \(type)")
        }
    }

    func testAShortListHasTheQuestionToAnswer() {
        let options = ["Table", "JSON"].map { AskOption(label: $0, description: nil, recommended: false) }
        let ask = Ask(id: "local/ask-1", machine: "local", session: nil, sessionName: nil, agent: "claude", terminal: nil, body: nil, links: [],
            questions: [AskQuestion(id: "q1", header: nil, question: "Which store?", options: options, multi: false, other: false)], atMs: 1, end: nil)
        func height(_ card: Card) -> CGFloat {
            let row = CardRow(card: card, isShort: true).environment(AppNavigation()).environment(CardPictures()).environment(hub().makeStore()).environment(\.theme, .hive)
            return UIHostingController(rootView: row).sizeThatFits(in: CGSize(width: 375, height: CGFloat.greatestFiniteMagnitude)).height
        }
        let note = card("note", "claude asks") { $0.short = "Which store?" }
        let question = card("question", "claude asks") {
            $0.short = "Which store?"
            $0.ask = ask
        }
        XCTAssertGreaterThan(height(question) - height(note), 88, "two answers, each a row of 44 points or more")
    }

    func testTheBannerSitsUnderAFeedsHeader() {
        let hub = hub()
        hub.feedViews = ["local/1": view(cards)]
        hub.current.needsYou = [bannerQuestion("request:local/s-2:claude:r1", session: "local/s-2", title: "Kitchen Manager", question: "Run the migration on the staging database now?")]
        for look in looks.prefix(2) {
            let store = hub.makeStore()
            let center = BannerCenter()
            let screen = withBanner(NavigationStack { FeedScreen(id: "local/1") }, store: store, center: center)
                .environment(store).environment(AppNavigation()).environment(CardPictures()).environment(FeedActions())
                .environment(DeviceManager(store: DeviceStore(url: FileManager.default.temporaryDirectory.appendingPathComponent("inbox-\(UUID().uuidString).json"))))
                .environment(\.theme, look.theme).tint(look.theme.color("accent"))
            let drawn = draw(screen, in: CGSize(width: 402, height: 874), fitted: false, settle: 0.2, style: look.theme.isLight ? .light : .dark, folder: "INBOX_SNAPSHOTS", name: "banner-feed-\(look.name)")
            drawn.window.isHidden = true
            XCTAssertNotNil(center.policy.current, "a banner shows")
            XCTAssertGreaterThanOrEqual(center.edges.top, 48, "\(look.name): the banner starts under the feed's header")
        }
    }

    func testTheFeedListDraws() {
        drawAll("feeds", hub: hub()) { InboxScreen() }
        drawAll("feeds-offline", hub: hub(link: .offline(reason: "no route to the hub"))) { InboxScreen() }
        let empty = FakeHub(snapshot: Snapshot(asOfMs: 1, sessions: [], machines: [machine("local")], looseTerminals: [], workspaces: [], needsYou: []), link: .connected(kex: "x", postQuantum: false))
        drawAll("feeds-empty", hub: empty) { InboxScreen() }
    }

    func testAFeedDrawsEachKindAndItsEmptyAndUnreachedStates() {
        let hub = hub()
        hub.feedViews = ["local/1": view(cards), "local/2": view([]), "attic/5": view([], isLoaded: false, problem: "attic cannot be reached")]
        drawAll("feed", hub: hub, height: 2730) { FeedScreen(id: "local/1") }
        let short = self.hub()
        short.feedViews = hub.feedViews
        short.current.feeds[0].cards = "short"
        drawAll("feed-short", hub: short, height: 1400) { FeedScreen(id: "local/1") }
        drawAll("feed-empty", hub: hub) { FeedScreen(id: "local/2") }
        drawAll("feed-unreached", hub: hub) { FeedScreen(id: "attic/5") }
    }

    func testAnOpenedCardDraws() {
        let hub = hub()
        var pull = cards[1]
        pull.body = "Paste a link and the recipe comes in.\n\n- Reads the page first\n- Falls back to the text"
        pull.url = "https://example.com/pull/214"
        let updates = [CardUpdate(summary: "Approved by robin", atMs: pull.atMs, marker: nil, isStrong: true), CardUpdate(summary: "Reopened", atMs: pull.atMs - 60_000, marker: "Reopened", isStrong: false)]
        let detail = CardPull(reviewers: [CardReviewer(login: "robin", review: "approved")], checks: [CardCheck(name: "e2e", state: "failing", url: "https://example.com"), CardCheck(name: "lint", state: "passing", url: nil)])
        hub.cardViews = [
            pull.id: CardView(card: pull, updates: updates, isLoaded: true, pull: detail, pullProblem: nil, problem: nil),
            cards[2].id: CardView(card: cards[2], updates: [], isLoaded: true, pull: nil, pullProblem: nil, problem: nil),
            cards[3].id: CardView(card: cards[3], updates: [], isLoaded: true, pull: nil, pullProblem: nil, problem: nil),
        ]
        drawAll("card-pr", hub: hub, height: 1100) { CardScreen(id: pull.id) }
        drawAll("card-release", hub: hub) { CardScreen(id: cards[2].id) }
        drawAll("card-chart", hub: hub) { CardScreen(id: cards[3].id) }
    }
}
