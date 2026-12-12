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
}
