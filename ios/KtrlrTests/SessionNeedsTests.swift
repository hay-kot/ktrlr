import KtrlrCore
import XCTest

final class SessionNeedsTests: XCTestCase {
    private func item(_ id: String, _ source: NeedsYouSource, session: String?) -> NeedsYouItem {
        NeedsYouItem(id: id, source: source, machine: "local", session: session, title: "t", repo: "", terminal: nil, question: "Q?", options: [], header: nil, multi: false, other: false, atMs: 1)
    }

    func testASessionGetsItsAsksAndTerminalMenusOnly() {
        let items = [
            item("ask:1", .ask, session: "local/s-1"),
            item("terminal:t1", .terminalQuestion, session: "local/s-1"),
            item("request:r1", .conversationQuestion, session: "local/s-1"),
            item("ask:2", .ask, session: "local/s-2"),
            item("ask:3", .ask, session: nil),
        ]
        XCTAssertEqual(sessionNeeds(items: items, session: "local/s-1").map(\.id), ["ask:1", "terminal:t1"])
        XCTAssertEqual(sessionNeeds(items: items, session: "local/s-9").map(\.id), [])
    }
}
