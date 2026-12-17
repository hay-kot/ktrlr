import KtrlrCore
import XCTest

@testable import Ktrlr

final class SessionNeedsTests: XCTestCase {
    private func item(_ id: String, _ source: NeedsYouSource, session: String?, terminal: String? = nil, agent: String? = nil) -> NeedsYouItem {
        NeedsYouItem(id: id, source: source, machine: "local", session: session, title: "t", repo: "", terminal: terminal, agent: agent, question: "Q?", options: [], header: nil, multi: false, other: false, atMs: 1)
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

    func testACardInTheSessionNamesTheAgentThatAsks() {
        for source in [NeedsYouSource.terminalQuestion, .ask, .permission, .conversationQuestion] {
            XCTAssertEqual(item("i", source, session: "local/s-1", agent: "reviewer").askedBy, "reviewer asks")
        }
        XCTAssertEqual(item("terminal:t3", .terminalQuestion, session: "local/s-1").askedBy, "Waiting", "a shell has no agent to name")
        XCTAssertEqual(item("ask:1", .ask, session: "local/s-1").askedBy, "Asks")
    }

    func testATerminalOfASessionOpensInItsSessionAndALooseOneOnItsOwn() {
        XCTAssertEqual(QuestionPlace(item("terminal:t2", .terminalQuestion, session: "local/s-1", terminal: "local/t2")), .session(SessionRef(id: "local/s-1", terminal: "local/t2")))
        XCTAssertEqual(QuestionPlace(item("terminal:t3", .terminalQuestion, session: nil, terminal: "local/t3")), .looseTerminal(LooseTerminalRef(address: "local/t3", name: "t")))
        XCTAssertEqual(QuestionPlace(item("request:r1", .permission, session: "local/s-1")), .session(SessionRef(id: "local/s-1")))
        XCTAssertNil(QuestionPlace(item("approval:1", .pluginApproval, session: nil)))
    }
}
