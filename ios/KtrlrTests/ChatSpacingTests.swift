import SwiftUI
import XCTest

@testable import Ktrlr

final class ChatSpacingTests: XCTestCase {
    func testLineSpacingGrowsWithTheTextStep() {
        XCTAssertGreaterThan(ChatTextSize.lineSpacing(step: 0), 0)
        XCTAssertGreaterThan(ChatTextSize.lineSpacing(step: 4), ChatTextSize.lineSpacing(step: 0))
        XCTAssertLessThan(ChatTextSize.lineSpacing(step: -3), ChatTextSize.lineSpacing(step: 0))
        XCTAssertEqual(ChatTextSize.lineSpacing(step: 99), ChatTextSize.lineSpacing(step: 4))
    }

    func testTurnsSitFurtherApartThanBlocksInsideOne() {
        XCTAssertGreaterThan(ChatTextSize.turnSpacing, 12)
    }

    func testOverscrollPastTheEndIsNoDistance() {
        XCTAssertEqual(ChatTextSize.distanceToEnd(contentHeight: 1000, contentInsetBottom: 0, visibleMaxY: 1060), 0)
        XCTAssertEqual(ChatTextSize.distanceToEnd(contentHeight: 1000, contentInsetBottom: 0, visibleMaxY: 700), 300)
        XCTAssertEqual(ChatTextSize.distanceToEnd(contentHeight: 1000, contentInsetBottom: 20, visibleMaxY: 1000), 20)
    }

    func testOnlyAMoveUpOrAnOpenedRowEndsTheFollowing() {
        func at(_ visibleEnd: CGFloat, of contentHeight: CGFloat) -> ScrollEnd {
            ScrollEnd(nearBottom: contentHeight - visibleEnd < 80, height: 400, contentHeight: contentHeight, visibleEnd: visibleEnd)
        }
        let end = at(1000, of: 1000)
        XCTAssertTrue(at(1000, of: 1300).follows(from: end, following: true, opening: false), "a large piece of an answer arrives at once")
        XCTAssertFalse(at(900, of: 1000).follows(from: at(930, of: 1000), following: true, opening: false), "the person scrolls up")
        XCTAssertFalse(at(900, of: 1300).follows(from: end, following: true, opening: false), "also while the answer grows")
        XCTAssertFalse(at(1000, of: 1300).follows(from: end, following: true, opening: true), "an opened row stays where it is")
        XCTAssertFalse(at(900, of: 1300).follows(from: at(800, of: 1300), following: false, opening: false), "on the way down, not there yet")
        XCTAssertTrue(at(1250, of: 1300).follows(from: at(1200, of: 1300), following: false, opening: false), "back at the end")
    }
}
