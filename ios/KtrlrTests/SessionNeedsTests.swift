import KtrlrCore
import XCTest

@testable import Ktrlr

final class SessionNeedsTests: XCTestCase {
    private func item(_ id: String, _ source: NeedsYouSource, session: String?, terminal: String? = nil, agent: String? = nil) -> NeedsYouItem {
        NeedsYouItem(id: id, source: source, machine: "local", session: session, title: "t", repo: "", terminal: terminal, agent: agent, question: "Q?", options: [], header: nil, multi: false, other: false, atMs: 1)
    }

    func testACardInTheSessionNamesTheAgentThatAsks() {
        for source in [NeedsYouSource.terminalQuestion, .ask, .permission, .conversationQuestion] {
            XCTAssertEqual(item("i", source, session: "local/s-1", agent: "reviewer").askedBy, "reviewer asks")
        }
        XCTAssertEqual(item("terminal:t3", .terminalQuestion, session: "local/s-1").askedBy, "Waiting", "a shell has no agent to name")
        XCTAssertEqual(item("ask:1", .ask, session: "local/s-1").askedBy, "Asks")
    }

    func testATerminalOfASessionOpensInItsSessionAndALooseOneOnItsOwn() {
        XCTAssertEqual(QuestionPlace(item("terminal:t2", .terminalQuestion, session: "local/s-1", terminal: "local/t2")), .session(SessionRef(id: "local/s-1", part: "local/t2")))
        XCTAssertEqual(QuestionPlace(item("terminal:t3", .terminalQuestion, session: nil, terminal: "local/t3")), .looseTerminal(LooseTerminalRef(address: "local/t3", name: "t", machine: "local")))
        XCTAssertEqual(QuestionPlace(item("request:r1", .permission, session: "local/s-1")), .session(SessionRef(id: "local/s-1")))
        XCTAssertEqual(QuestionPlace(item("request:r1", .permission, session: "local/s-1", agent: "pi")), .session(SessionRef(id: "local/s-1", part: "agent:pi")), "the chat of the agent that asks")
        XCTAssertNil(QuestionPlace(item("approval:1", .pluginApproval, session: nil)))
    }
}
