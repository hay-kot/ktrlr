import XCTest

@testable import Ktrlr

final class ComposerActionTests: XCTestCase {
    func testIdleBoxSends() {
        XCTAssertEqual(ComposerAction.primary(working: false, hasText: false), .send)
        XCTAssertEqual(ComposerAction.primary(working: false, hasText: true), .send)
    }

    func testRunningTurnWithEmptyBoxStops() {
        XCTAssertEqual(ComposerAction.primary(working: true, hasText: false), .stop)
    }

    func testTypedFollowUpSendsWhileATurnRuns() {
        XCTAssertEqual(ComposerAction.primary(working: true, hasText: true), .send)
    }
}
