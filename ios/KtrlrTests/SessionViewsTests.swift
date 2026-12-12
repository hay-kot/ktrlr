import KtrlrCore
import XCTest

@testable import Ktrlr

final class SessionViewsTests: XCTestCase {
    private func terminal(_ name: String) -> SessionTerminal {
        SessionTerminal(address: name, name: name, role: "shell", status: nil, machine: "local", reportKind: nil, reportMsg: nil)
    }

    func testChatOnlyListsWhenEnabled() {
        XCTAssertEqual(availableViews(terminals: [terminal("a")], chatEnabled: false), [.terminal(0)])
        XCTAssertEqual(availableViews(terminals: [terminal("a")], chatEnabled: true), [.chat, .terminal(0)])
    }

    func testNoTerminalNoChatHasNoViews() {
        XCTAssertEqual(availableViews(terminals: [], chatEnabled: false), [])
    }

    func testRowHidesForASingleView() {
        XCTAssertFalse(ViewChips.isVisible(terminals: [terminal("a")], chatEnabled: false, shown: .terminal(0)))
        XCTAssertFalse(ViewChips.isVisible(terminals: [], chatEnabled: true, shown: .chat))
        XCTAssertFalse(ViewChips.isVisible(terminals: [], chatEnabled: false, shown: .chat))
    }

    func testRowShowsForSeveralViews() {
        XCTAssertTrue(ViewChips.isVisible(terminals: [terminal("a")], chatEnabled: true, shown: .chat))
        XCTAssertTrue(ViewChips.isVisible(terminals: [terminal("a"), terminal("b")], chatEnabled: false, shown: .terminal(0)))
    }

    func testRowWaitsForTheDefaultView() {
        XCTAssertFalse(ViewChips.isVisible(terminals: [terminal("a"), terminal("b")], chatEnabled: false, shown: nil))
    }
}
