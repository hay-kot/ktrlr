import KtrlrCore
import XCTest

@testable import Ktrlr

final class SessionChipTests: XCTestCase {
    private let chips = SessionChips(all: 3, needsYou: 0, code: 2, chats: 1, lanes: [ChipCount(name: "lane", count: 2)], machines: [])

    func testKindChoicesFilterInRustAndTerminalsHideTheSessions() {
        XCTAssertEqual(SessionChip.sessions.filter.kind, "code")
        XCTAssertEqual(SessionChip.chats.filter.kind, "chat")
        XCTAssertFalse(SessionChip.terminals.showsSessions)
        XCTAssertTrue(SessionChip.terminals.showsLooseTerminals)
        XCTAssertFalse(SessionChip.sessions.showsLooseTerminals)
        XCTAssertFalse(SessionChip.chats.showsLooseTerminals)
        XCTAssertTrue(SessionChip.all.showsLooseTerminals)
    }

    func testTheFilterControlNamesTheActiveChoice() {
        XCTAssertNil(SessionChip.all.filterName)
        XCTAssertNil(SessionChip.needsYou.filterName)
        XCTAssertEqual(SessionChip.chats.filterName, "Chats")
        XCTAssertEqual(SessionChip.lane("lane").filterName, "lane")
    }

    func testAChoiceWithNothingBehindItFallsBackToAll() {
        XCTAssertEqual(SessionChip.needsYou.available(in: chips, terminals: 0), .all)
        XCTAssertEqual(SessionChip.terminals.available(in: chips, terminals: 0), .all)
        XCTAssertEqual(SessionChip.terminals.available(in: chips, terminals: 1), .terminals)
        XCTAssertEqual(SessionChip.lane("gone").available(in: chips, terminals: 0), .all)
        XCTAssertEqual(SessionChip.lane("lane").available(in: chips, terminals: 0), .lane("lane"))
        XCTAssertEqual(SessionChip.chats.available(in: chips, terminals: 0), .chats)
    }
}
