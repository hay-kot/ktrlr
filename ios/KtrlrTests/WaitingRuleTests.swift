import KtrlrCore
import XCTest

@testable import Ktrlr

final class WaitingRuleTests: XCTestCase {
    private func item(_ id: String, session: String?, terminal: String? = nil, agent: String? = nil, source: NeedsYouSource = .conversationQuestion) -> NeedsYouItem {
        NeedsYouItem(id: id, source: source, machine: "local", session: session, title: "t", repo: "", terminal: terminal, agent: agent, question: "Q?", options: [], header: nil, multi: false, other: false, atMs: 1)
    }

    func testNothingWaitingLeavesNoMark() {
        let rule = WaitingRule(items: [])
        XCTAssertEqual(rule.count, 0)
        XCTAssertNil(rule.target)
    }

    func testOneQuestionInAnotherSessionOpensThatSession() {
        let rule = WaitingRule(items: [item("a", session: "local/s-2", agent: "pi")], session: "local/s-1")
        XCTAssertEqual(rule.count, 1)
        XCTAssertEqual(rule.target, .place(.session(SessionRef(id: "local/s-2", part: "agent:pi"))))
        XCTAssertEqual(WaitingRule(items: [item("b", session: nil, terminal: "local/t3", source: .terminalQuestion)]).target, .place(.looseTerminal(LooseTerminalRef(address: "local/t3", name: "t", machine: "local"))))
    }

    func testOneQuestionInTheSameSessionShowsItsPart() {
        let rule = WaitingRule(items: [item("a", session: "local/s-1", terminal: "local/t2", source: .terminalQuestion)], session: "local/s-1")
        XCTAssertEqual(rule.count, 1)
        XCTAssertEqual(rule.target, .otherPart("local/t2"))
    }

    func testSeveralQuestionsOpenTheNeedsYouPage() {
        let items = [item("a", session: "local/s-1", agent: "pi"), item("b", session: "local/s-2")]
        let rule = WaitingRule(items: items, session: "local/s-1")
        XCTAssertEqual(rule.count, 2)
        XCTAssertEqual(rule.target, .needsYou)
    }

    func testAQuestionWithNoPlaceOpensTheNeedsYouPage() {
        let rule = WaitingRule(items: [item("approval:1", session: nil, source: .pluginApproval)])
        XCTAssertEqual(rule.count, 1)
        XCTAssertEqual(rule.target, .needsYou)
    }

    func testWhatThePageShowsNeverCounts() {
        let here = item("a", session: "local/s-1", terminal: "local/t1", source: .terminalQuestion)
        let elsewhere = item("b", session: "local/s-1", terminal: "local/t2", source: .terminalQuestion)
        let onlyHere = WaitingRule(items: [here], session: "local/s-1") { $0.id == "a" }
        XCTAssertEqual(onlyHere.count, 0)
        XCTAssertNil(onlyHere.target)
        let both = WaitingRule(items: [here, elsewhere], session: "local/s-1") { $0.id == "a" }
        XCTAssertEqual(both.count, 1)
        XCTAssertEqual(both.target, .otherPart("local/t2"))
    }

    @MainActor
    func testTheMarkLeadsWhereItsTargetSays() {
        let nav = AppNavigation()
        var shown: String??
        nav.follow(.otherPart("agent:pi")) { shown = .some($0) }
        XCTAssertEqual(shown, .some("agent:pi"))
        XCTAssertTrue(nav.path.isEmpty, "a part of the session on screen needs no push")
        nav.follow(.place(.session(SessionRef(id: "local/s-2"))))
        XCTAssertEqual(nav.path.count, 1)
        nav.follow(.needsYou)
        XCTAssertEqual(nav.path.count, 1, "the page replaces what was pushed")
        nav.follow(nil)
        XCTAssertEqual(nav.path.count, 1)
    }
}
