import KtrlrCore
import SwiftUI
import XCTest

@testable import Ktrlr

@MainActor
final class TrunkTests: XCTestCase {
    private func scratchDefaults() throws -> UserDefaults {
        let name = "trunk-tests-\(UUID().uuidString)"
        let defaults = try XCTUnwrap(UserDefaults(suiteName: name))
        addTeardownBlock { UserDefaults.standard.removePersistentDomain(forName: name) }
        return defaults
    }

    func testFoldsAndTheLastPartOutliveTheApp() throws {
        let defaults = try scratchDefaults()
        let memory = TrunkMemory(defaults: defaults)
        XCTAssertFalse(memory.isFolded("local/s-1"), "a running session starts open")
        XCTAssertTrue(memory.isFolded("local/s-1", byDefault: true), "a stopped one folded")
        memory.setFolded(false, "local/s-1")
        memory.setFolded(true, "local/s-2")
        memory.setFolded(true, "section:Chats")
        memory.setLastPart("agent:claude", of: "local/s-1")
        let later = TrunkMemory(defaults: defaults)
        XCTAssertFalse(later.isFolded("local/s-1", byDefault: true), "what the person chose wins")
        XCTAssertTrue(later.isFolded("local/s-2"))
        XCTAssertTrue(later.isFolded("section:Chats"))
        XCTAssertEqual(later.lastPart(of: "local/s-1"), "agent:claude")
        XCTAssertNil(later.lastPart(of: "local/s-2"))
    }

    func testTheHeadersPartKeepsHalfTheRoomAndMoreWhenTheSessionLeavesSome() {
        let widths = { (first: CGFloat, second: CGFloat) in HeaderNames.widths(first: first, second: second, room: 210, spacing: 10) }
        XCTAssertEqual(widths(60, 80).0, 60)
        XCTAssertEqual(widths(60, 80).1, 80, "both fit")
        XCTAssertEqual(widths(60, 400).0, 60)
        XCTAssertEqual(widths(60, 400).1, 140, "a long session name shortens first")
        XCTAssertEqual(widths(300, 400).0, 110, accuracy: 0.01)
        XCTAssertEqual(widths(300, 400).1, 90, accuracy: 0.01)
        XCTAssertEqual(widths(300, 40).0, 160, "a short session name leaves the part its rest")
        XCTAssertEqual(widths(300, 0).0, 210)
    }

    func testTheStripNamesTheHubFirstThenTheMachinesBehindIt() {
        let machine = { (name: String, link: String) in Machine(name: name, link: link, error: nil, lastSeenMs: nil, version: nil, target: nil, stale: false, asOfMs: nil) }
        let machines = [machine("local", "connected"), machine("forge", "connecting"), machine("attic", "offline"), machine("barn", "host_key")]
        let says = { (link: LinkState, machines: [Machine]) in ConnectionNotice.current(link: link, asOf: nil, hub: "studio", machines: machines) { $0 } }
        let up = LinkState.connected(kex: "k", postQuantum: true)
        XCTAssertNil(says(up, Array(machines.prefix(2))), "a machine that still connects is not out of reach")
        XCTAssertEqual(says(up, Array(machines.prefix(3))), ConnectionNotice(text: "Couldn't connect to attic", hasDetail: true))
        XCTAssertEqual(says(up, machines)?.text, "Couldn't connect to attic and 1 more")
        XCTAssertEqual(says(.offline(reason: "x"), machines), ConnectionNotice(text: "Couldn't connect to studio", hasDetail: true))
        XCTAssertEqual(says(.reconnecting, machines), ConnectionNotice(text: "Reconnecting to studio", hasDetail: false))
    }

    func testVoiceOverPlacesAPartInItsSession() {
        let part = TreePart(id: "terminal:t1", name: "dev server", program: "terminal", agent: nil, target: .terminal(address: "t1"), asks: false)
        XCTAssertEqual(part.spoken(position: 3, of: 4, session: "Pantry search"), "dev server, terminal, 3 of 4 in Pantry search")
        let agent = TreePart(id: "agent:pi", name: "pi", program: "pi", agent: "pi", target: .chat(agent: "pi"), asks: true)
        XCTAssertEqual(agent.spoken(position: 1, of: 1, session: "Export"), "pi, agent, in Export, needs you")
    }

    func testEveryMatchOfAWordIsMarked() {
        let marked = highlighted("Log the logs", words: ["log"], theme: .hive)
        let found = marked.runs.filter { $0.backgroundColor != nil }.map { String(marked[$0.range].characters) }
        XCTAssertEqual(found, ["Log", "log"])
    }

    func testNeedsYouIsOnScreenOnlyWhileItsPageShows() {
        let nav = AppNavigation()
        nav.showNeedsYou()
        XCTAssertEqual(nav.path.count, 1)
        XCTAssertFalse(nav.location.onNeedsYou, "pushed is not yet on screen")
        nav.needsYouAppeared()
        XCTAssertTrue(nav.location.onNeedsYou)
        nav.open(session: "local/s-1")
        nav.needsYouDisappeared()
        XCTAssertFalse(nav.location.onNeedsYou, "a session over it covers it")
        nav.showTree()
        XCTAssertTrue(nav.path.isEmpty)
        XCTAssertFalse(nav.location.onNeedsYou)
    }

    func testTheSidebarOpensOnlyOnTheTree() {
        let nav = AppNavigation()
        nav.openSidebar()
        XCTAssertTrue(nav.sidebarOpen)
        nav.closeSidebar()
        nav.push(Place.settings)
        nav.openSidebar()
        XCTAssertFalse(nav.sidebarOpen, "a pushed page owns the left edge for its back swipe")
        nav.showTree()
        nav.openSidebar()
        nav.open(session: "local/s-1")
        XCTAssertFalse(nav.sidebarOpen, "opening a session closes it")
    }

    func testAPickInTheSidebarClosesItAndPushesThePage() {
        let nav = AppNavigation()
        nav.openSidebar()
        nav.go(to: .settings)
        XCTAssertFalse(nav.sidebarOpen)
        XCTAssertEqual(nav.path.count, 1)
        nav.showTree()
        nav.openSidebar()
        nav.go(to: .needsYou)
        XCTAssertFalse(nav.sidebarOpen)
        XCTAssertEqual(nav.path.count, 1)
    }

    func testTheDrawerIsAsWideAsDrawnAndSettlesWhereTheFingerWouldRest() {
        XCTAssertEqual(SidebarLayout.width(in: 402), 304)
        XCTAssertEqual(SidebarLayout.width(in: 320), 256, "80 percent of a narrow screen")
        XCTAssertEqual(SidebarLayout.progress(translation: -20, width: 304), 0)
        XCTAssertEqual(SidebarLayout.progress(translation: 152, width: 304), 0.5)
        XCTAssertEqual(SidebarLayout.progress(translation: 900, width: 304), 1)
        XCTAssertFalse(SidebarLayout.opens(translation: 100, velocity: 0, width: 304))
        XCTAssertTrue(SidebarLayout.opens(translation: 200, velocity: 0, width: 304))
        XCTAssertTrue(SidebarLayout.opens(translation: 100, velocity: 1200, width: 304), "a short flick opens it")
        XCTAssertFalse(SidebarLayout.opens(translation: 200, velocity: -1200, width: 304), "a flick back closes it")
    }
}
