import KtrlrCore
import XCTest

@testable import Ktrlr

final class SessionViewsTests: XCTestCase {
    private func terminal(_ name: String, address: String? = nil) -> SessionTerminal {
        SessionTerminal(address: address ?? name, name: name, role: "shell", status: nil, machine: "local", reportKind: nil, reportMsg: nil)
    }

    private func agent(_ name: String, view: String, state: String = "running", terminal: String? = nil, at: Int64? = nil) -> SessionAgent {
        SessionAgent(name: name, driver: nil, view: view, state: state, status: nil, terminal: terminal, activeAtMs: at)
    }

    func testChatOnlyListsForAnAgentInTheConversationView() {
        XCTAssertEqual(availableViews(terminals: [terminal("a")], chatAgents: []), [.terminal(0)])
        XCTAssertEqual(availableViews(terminals: [terminal("a")], chatAgents: ["claude"]), [.chat("claude"), .terminal(0)])
    }

    func testEachAgentInTheConversationViewThatIsNotClosedIsAChatView() {
        let agents = [agent("claude", view: "conversation"), agent("pi", view: "conversation", state: "stopped"), agent("old", view: "conversation", state: "closed"), agent("codex", view: "terminal")]
        XCTAssertEqual(chatAgents(agents), ["claude", "pi"])
        XCTAssertEqual(availableViews(terminals: [terminal("codex")], chatAgents: chatAgents(agents)), [.chat("claude"), .chat("pi"), .terminal(0)])
    }

    func testNoTerminalNoChatHasNoViews() {
        XCTAssertEqual(availableViews(terminals: [], chatAgents: []), [])
    }

    func testRowHidesForASingleView() {
        XCTAssertFalse(ViewChips.isVisible(terminals: [terminal("a")], chatAgents: [], shown: .terminal(0)))
        XCTAssertFalse(ViewChips.isVisible(terminals: [], chatAgents: ["claude"], shown: .chat("claude")))
        XCTAssertFalse(ViewChips.isVisible(terminals: [], chatAgents: [], shown: .terminal(0)))
    }

    func testRowShowsForSeveralViews() {
        XCTAssertTrue(ViewChips.isVisible(terminals: [terminal("a")], chatAgents: ["claude"], shown: .chat("claude")))
        XCTAssertTrue(ViewChips.isVisible(terminals: [terminal("a"), terminal("b")], chatAgents: [], shown: .terminal(0)))
        XCTAssertTrue(ViewChips.isVisible(terminals: [], chatAgents: ["claude", "pi"], shown: .chat("pi")), "two agents are a choice with no terminal at all")
    }

    func testRowWaitsForAView() {
        XCTAssertFalse(ViewChips.isVisible(terminals: [terminal("a"), terminal("b")], chatAgents: [], shown: nil))
    }

    func testOneConversationAgentSaysChatAsItAlwaysDid() {
        let chips = viewChips(terminals: [terminal("shell")], chatAgents: ["claude"])
        XCTAssertEqual(chips.map(\.title), ["Chat", "Terminal"])
        XCTAssertEqual(chips.map(\.id), ["view-chat", "view-terminal-shell"])
    }

    func testSeveralConversationAgentsEachSayTheirName() {
        let chips = viewChips(terminals: [terminal("shell"), terminal("codex")], chatAgents: ["claude", "pi"])
        XCTAssertEqual(chips.map(\.title), ["claude", "pi", "shell", "codex"])
        XCTAssertEqual(chips.map(\.id), ["view-chat-claude", "view-chat-pi", "view-terminal-shell", "view-terminal-codex"])
        XCTAssertEqual(chips.map(\.view), [.chat("claude"), .chat("pi"), .terminal(0), .terminal(1)])
    }

    func testTheLastActiveAgentOpensInItsChatOrItsOwnTerminal() {
        let terminals = [terminal("shell", address: "t1"), terminal("codex", address: "t2")]
        let chatNewest = [agent("codex", view: "terminal", terminal: "t2", at: 10), agent("pi", view: "conversation", at: 30)]
        XCTAssertEqual(defaultView(terminals: terminals, agents: chatNewest), .chat("pi"))
        let terminalNewest = [agent("codex", view: "terminal", terminal: "t2", at: 50), agent("pi", view: "conversation", at: 30)]
        XCTAssertEqual(defaultView(terminals: terminals, agents: terminalNewest), .terminal(1), "its own terminal, not the first one")
    }

    func testASessionOpensOnTheTerminalThePersonCameForWhileItHasIt() {
        let terminals = [terminal("shell", address: "t1"), terminal("codex", address: "t2")]
        let agents = [agent("codex", view: "terminal", terminal: "t2", at: 10), agent("pi", view: "conversation", at: 30)]
        XCTAssertEqual(openingView(terminals: terminals, agents: agents, asked: "t2"), .terminal(1), "not the chat that was active last")
        XCTAssertEqual(openingView(terminals: terminals, agents: agents, asked: "gone"), .chat("pi"))
        XCTAssertEqual(openingView(terminals: terminals, agents: agents, asked: nil), .chat("pi"))
    }

    func testAClosedAgentNeverOpensAndASessionWithOneAgentOpensIt() {
        let terminals = [terminal("claude", address: "t1")]
        let closed = [agent("claude", view: "terminal", terminal: "t1", at: 1), agent("pi", view: "conversation", state: "closed", at: 99)]
        XCTAssertEqual(defaultView(terminals: terminals, agents: closed), .terminal(0))
        XCTAssertEqual(defaultView(terminals: [], agents: [agent("pi", view: "conversation")]), .chat("pi"))
    }

    func testASessionWithNoAgentOpensItsFirstTerminalAndOneWithNothingOpensNothing() {
        XCTAssertEqual(defaultView(terminals: [terminal("shell")], agents: []), .terminal(0))
        XCTAssertNil(defaultView(terminals: [], agents: []))
    }
}
