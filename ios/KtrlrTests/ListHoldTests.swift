import KtrlrCore
import SwiftUI
import XCTest

@testable import Ktrlr

@MainActor
private final class NextFrame: NSObject {
    private let then: () -> Void
    private init(then: @escaping () -> Void) { self.then = then }

    static func wait(then: @escaping () -> Void) {
        CADisplayLink(target: NextFrame(then: then), selector: #selector(fire)).add(to: .main, forMode: .common)
    }

    @objc private func fire(_ link: CADisplayLink) {
        link.invalidate()
        then()
    }
}

/// The real list of a feed in a window, while the hub changes its cards. Each card has a height of its own, and a card is found on the
/// screen by it.
@MainActor
final class ListHoldTests: XCTestCase {
    private struct Shown {
        let window: UIWindow
        let pages: UINavigationController
        let model: FeedModel
        let list: UICollectionView
        let feed: FakeFeed
        let hub: FakeHub
    }

    private var window: UIWindow?

    override func tearDown() async throws {
        window?.isHidden = true
        window = nil
    }

    private func card(_ name: String, lines: Int, hoursAgo: Double, unread: Bool = false, archived: String? = nil) -> Card {
        let text = (1...lines).map { "Line \($0) of \(name)" }.joined(separator: "\n\n")
        return Card(
            id: "local/\(name)", kind: "note", title: name, url: nil, level: "info", urgent: false, atMs: Int64((Date().timeIntervalSince1970 - hoursAgo * 3600) * 1000), unread: unread, wasUnread: unread,
            lead: "Note", excerpt: text, showAll: nil, short: "", body: text, highlights: [], facts: nil, chart: nil, picture: nil, listPicture: nil, alt: "", digest: "", archived: archived)
    }

    /// Ten cards of today and yesterday, or of the days before.
    private func cards(from hours: Double = 0, unread: Bool = false) -> [Card] {
        [3, 14, 1, 9, 5, 12, 2, 7, 10, 4].enumerated().map { card("card \($0)", lines: $1, hoursAgo: hours + Double($0) * 6 + 0.01, unread: unread) }
    }

    private func view(_ cards: [Card], archived: [Card] = [], hasMore: Bool = false) -> FeedView {
        FeedView(open: CardList(cards: cards, hasMore: hasMore, isLoaded: true), archived: CardList(cards: archived, hasMore: false, isLoaded: !archived.isEmpty), problem: nil, isCurrent: true)
    }

    private func show(_ cards: [Card], archived: [Card] = [], isWatched: Bool = false) async throws -> Shown {
        let hub = FakeHub(snapshot: Snapshot(asOfMs: 1, sessions: [], machines: [], looseTerminals: [], workspaces: [], needsYou: []), link: .connected(kex: "x", postQuantum: false))
        hub.feedViews["local/1"] = view(cards, archived: archived)
        let store = hub.makeStore()
        let model = FeedModel()
        await model.open("local/1", hub: store)
        let devices = DeviceManager(store: DeviceStore(url: FileManager.default.temporaryDirectory.appendingPathComponent("hold-\(UUID().uuidString).json")))
        let screen = FeedCards(machine: "local", feed: nil, model: model, isWatched: isWatched)
            .environment(store).environment(AppNavigation()).environment(CardPictures()).environment(FeedActions()).environment(devices).environment(\.theme, .hive)
        let scene = try XCTUnwrap(UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }.first)
        let window = UIWindow(windowScene: scene)
        self.window = window
        let pages = UINavigationController(rootViewController: UIHostingController(rootView: screen))
        pages.isNavigationBarHidden = true
        window.rootViewController = pages
        window.makeKeyAndVisible()
        window.layoutIfNeeded()
        func inside(_ view: UIView) -> UICollectionView? { (view as? UICollectionView) ?? view.subviews.lazy.compactMap(inside).first }
        var list: UICollectionView?
        while list == nil {
            await frame()
            list = inside(window)
        }
        let shown = Shown(window: window, pages: pages, model: model, list: list!, feed: try XCTUnwrap(hub.openedFeeds.first), hub: hub)
        await settle(shown)
        return shown
    }

    /// The next frame the screen draws: SwiftUI lays the list out and reports places with it.
    private func frame() async {
        await withCheckedContinuation { next in NextFrame.wait { next.resume() } }
    }

    /// Until the list drew the same for a while.
    private func settle(_ shown: Shown) async {
        var last: [CGFloat] = []
        var same = 0
        while same < 30 {
            await frame()
            let now = [shown.list.contentOffset.y, shown.list.contentSize.height] + shown.list.visibleCells.map(\.frame.minY).sorted()
            same = now == last ? same + 1 : 0
            last = now
        }
    }

    /// In steps, as a finger does, the rows on the way get their heights. At once, the list has only guessed them.
    private func scroll(_ shown: Shown, to y: CGFloat, atOnce: Bool = false) async {
        while shown.list.contentOffset.y < y {
            shown.list.contentOffset.y = atOnce ? y : min(y, shown.list.contentOffset.y + 200)
            await frame()
        }
        await settle(shown)
    }

    private func change(_ shown: Shown, to cards: [Card], archived: [Card] = [], hasMore: Bool = false) async {
        shown.feed.listener.onFeed(view: view(cards, archived: archived, hasMore: hasMore))
        // The cards, then the fold of the archive and what is in it.
        await hasRows(shown, cards.count + 1 + (hasMore ? 1 : 0) + (shown.model.showsArchived ? archived.count : 0))
    }

    private func hasRows(_ shown: Shown, _ count: Int) async {
        while (0..<shown.list.numberOfSections).reduce(0, { $0 + shown.list.numberOfItems(inSection: $1) }) != count { await frame() }
        await settle(shown)
    }

    private func scrollToEnd(_ shown: Shown) async {
        var end: CGFloat { shown.list.contentSize.height + shown.list.adjustedContentInset.bottom - shown.list.bounds.height }
        // The rows on the way get their heights, which moves the end.
        while shown.list.contentOffset.y < end - 1 {
            shown.list.contentOffset.y = min(end, shown.list.contentOffset.y + 200)
            await frame()
        }
        await settle(shown)
    }

    /// The rows leave under an opened card and come back where they were.
    private func openAndCloseACard(_ shown: Shown) async {
        shown.pages.pushViewController(UIViewController(), animated: false)
        while shown.list.window != nil { await frame() }
        shown.pages.popViewController(animated: false)
        while shown.list.window == nil { await frame() }
        await settle(shown)
    }

    /// Where the rows on the screen are, by their height.
    private func places(_ shown: Shown, inArchive: Bool = true) -> [CGFloat: CGFloat] {
        let cells = shown.list.visibleCells.filter { inArchive || shown.list.indexPath(for: $0)?.section != shown.list.numberOfSections - 1 }
        return Dictionary(cells.map { ((($0.frame.height * 3).rounded() / 3), shown.list.convert($0.frame, to: nil).minY) }, uniquingKeysWith: { first, _ in first })
    }

    private func assertHeld(_ before: [CGFloat: CGFloat], _ shown: Shown, _ what: String, file: StaticString = #filePath, line: UInt = #line) {
        let after = places(shown)
        let both = before.filter { after[$0.key] != nil }
        XCTAssertFalse(both.isEmpty, "\(what): none of the rows is still on the screen", file: file, line: line)
        for (height, y) in both { XCTAssertEqual(after[height]!, y, accuracy: 1, "\(what): the row of \(height) pt", file: file, line: line) }
    }

    func testANewCardAboveMovesNothing() async throws {
        for atOnce in [false, true] {
            let shown = try await show(cards())
            await scroll(shown, to: 1300, atOnce: atOnce)
            let before = places(shown)
            await change(shown, to: [card("new", lines: 17, hoursAgo: 0)] + cards())
            assertHeld(before, shown, "one new card, at once \(atOnce)")
            await change(shown, to: [card("newer", lines: 20, hoursAgo: 0), card("newest", lines: 6, hoursAgo: 0), card("new", lines: 17, hoursAgo: 0)] + cards())
            assertHeld(before, shown, "two more, at once \(atOnce)")
        }
    }

    func testADayThatComesOrGoesAboveMovesNothing() async throws {
        for atOnce in [false, true] {
            let old = cards(from: 30)
            let shown = try await show(old)
            await scroll(shown, to: 1300, atOnce: atOnce)
            let before = places(shown)
            // Taller than the screen, so the rows on it can leave it for a moment.
            await change(shown, to: [card("new", lines: 40, hoursAgo: 0)] + old)
            assertHeld(before, shown, "the first card of today, at once \(atOnce)")
            await change(shown, to: old)
            assertHeld(before, shown, "today goes with its only card, at once \(atOnce)")
        }
    }

    func testOlderCardsAtTheEndMoveNothing() async throws {
        let shown = try await show(cards())
        await scroll(shown, to: 900)
        let before = places(shown)
        await change(shown, to: cards() + [card("older", lines: 8, hoursAgo: 90), card("oldest", lines: 11, hoursAgo: 95)])
        assertHeld(before, shown, "the next page")
    }

    func testAChangeThatMovesNothingLeavesTheNextScrollAlone() async throws {
        let shown = try await show(cards())
        await scroll(shown, to: 900)
        await change(shown, to: cards() + [card("older", lines: 8, hoursAgo: 90)])
        let start = shown.list.contentOffset.y
        var seen: [CGFloat] = []
        let watch = shown.list.observe(\.contentOffset, options: .new) { _, new in MainActor.assumeIsolated { seen.append(new.newValue?.y ?? 0) } }
        for step in 1...5 {
            shown.list.contentOffset.y = start + CGFloat(step) * 60
            await frame()
        }
        await settle(shown)
        watch.invalidate()
        XCTAssertEqual(seen, seen.sorted(), "the list never goes back")
        XCTAssertEqual(shown.list.contentOffset.y, start + 300, accuracy: 1)
    }

    func testACardThatMovesToTheTopDoesNotTakeTheListAlong() async throws {
        let shown = try await show(cards())
        await scroll(shown, to: 1300)
        var before = places(shown)
        // The sixth card, the tallest on the screen, is also the first one whole on it.
        before[try XCTUnwrap(before.keys.max())] = nil
        var all = cards()
        var moved = all.remove(at: 5)
        moved.atMs = Int64(Date().timeIntervalSince1970 * 1000)
        await change(shown, to: [moved] + all)
        // The rows under it close the gap it left, or the ones over it do: the first that stays is held.
        let first = try XCTUnwrap(before.filter { $0.value > 400 }.min { $0.value < $1.value })
        XCTAssertEqual(try XCTUnwrap(places(shown)[first.key]), first.value, accuracy: 1)
    }

    /// The card is the first one of today, so its day comes in above the rows too. In a feed that has cards of today the list holds its
    /// place by itself, and this would check nothing.
    func testBringingACardBackFromTheArchiveMovesNothing() async throws {
        for lines in [2, 40] {
            func back(_ archived: String?) -> Card { card("back", lines: lines, hoursAgo: 0.005, archived: archived) }
            let under = [6, 11, 8, 13, 16].enumerated().map { card("old \($0)", lines: $1, hoursAgo: 60 + Double($0), archived: "Archived") }
            let old = cards(from: 30)
            let shown = try await show(old, archived: [back("Archived")] + under)
            await scrollToEnd(shown)

            let folded = places(shown)
            shown.model.showsArchived = true
            await hasRows(shown, old.count + 1 + 1 + under.count)
            assertHeld(folded, shown, "the archive opens, \(lines) lines")

            shown.list.contentOffset.y += 150
            await settle(shown)
            await openAndCloseACard(shown)
            let before = places(shown, inArchive: false)
            await change(shown, to: [back(nil)] + old, archived: under)
            assertHeld(before, shown, "the card is back in the feed, \(lines) lines")
        }
    }

    func testAtTheStartANewCardShows() async throws {
        let shown = try await show(cards())
        let start = shown.list.contentOffset.y
        await change(shown, to: [card("new", lines: 6, hoursAgo: 0)] + cards())
        XCTAssertEqual(shown.list.contentOffset.y, start, accuracy: 1)
    }

    func testACardThatOnlyPassedWhileTheListWasPutRightIsNotRead() async throws {
        for atOnce in [false, true] {
            let shown = try await show(cards(unread: true), isWatched: true)
            await scroll(shown, to: 1300, atOnce: atOnce)
            if !atOnce { XCTAssertEqual(shown.feed.marks["local/card 1"], true, "a card the person scrolled past is read") }
            let read = Set(shown.feed.marks.keys)
            await change(shown, to: [card("new", lines: 17, hoursAgo: 0, unread: true), card("newer", lines: 2, hoursAgo: 0, unread: true)] + cards(unread: true))
            XCTAssertEqual(Set(shown.feed.marks.keys).subtracting(read), [], "nobody saw another one, at once \(atOnce)")
        }
    }
}
