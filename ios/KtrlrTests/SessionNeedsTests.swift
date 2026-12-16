import KtrlrCore
import XCTest

final class SessionNeedsTests: XCTestCase {
    private func item(_ id: String, _ source: NeedsYouSource, session: String?, agent: String? = nil) -> NeedsYouItem {
        NeedsYouItem(id: id, source: source, machine: "local", session: session, title: "t", repo: "", terminal: nil, agent: agent, question: "Q?", options: [], header: nil, multi: false, other: false, atMs: 1)
    }

    func testASessionGetsItsAsksItsTerminalMenusAndTheRequestsOfAgentsNotOnScreen() {
        let items = [
            item("ask:1", .ask, session: "local/s-1"),
            item("terminal:t1", .terminalQuestion, session: "local/s-1"),
            item("request:r1", .conversationQuestion, session: "local/s-1", agent: "claude"),
            item("ask:2", .ask, session: "local/s-2"),
            item("ask:3", .ask, session: nil),
        ]
        XCTAssertEqual(sessionNeeds(items: items, session: "local/s-1", chatAgent: "claude").map(\.id), ["ask:1", "terminal:t1"])
        XCTAssertEqual(sessionNeeds(items: items, session: "local/s-1", chatAgent: "pi").map(\.id), ["ask:1", "terminal:t1", "request:r1"])
        XCTAssertEqual(sessionNeeds(items: items, session: "local/s-1", chatAgent: nil).map(\.id), ["ask:1", "terminal:t1", "request:r1"])
        XCTAssertEqual(sessionNeeds(items: items, session: "local/s-9", chatAgent: nil).map(\.id), [])
    }
}
