import XCTest

@testable import Ktrlr

final class ComposerActionTests: XCTestCase {
    func testOnlyARunningTurnWithNothingToSendStops() {
        let cases: [(name: String, working: Bool, hasText: Bool, hasAttachments: Bool, want: ComposerAction)] = [
            ("idle and empty", false, false, false, .send),
            ("idle with text", false, true, false, .send),
            ("idle with files", false, false, true, .send),
            ("a turn runs and the box is empty", true, false, false, .stop),
            ("a follow-up typed while a turn runs", true, true, false, .send),
            ("files with no text while a turn runs", true, false, true, .send),
        ]
        for row in cases {
            XCTAssertEqual(ComposerAction.primary(working: row.working, hasText: row.hasText, hasAttachments: row.hasAttachments), row.want, row.name)
        }
    }
}
