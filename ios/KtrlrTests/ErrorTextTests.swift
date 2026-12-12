import KtrlrCore
import XCTest

@testable import Ktrlr

final class ErrorTextTests: XCTestCase {
    func testAHubErrorReadsAsItsMessageOnly() {
        let error: Error = HubError.Failed(kind: "unavailable", message: "ktrl core stdio exited with 2: it is too old")
        XCTAssertEqual(error.plainText, "ktrl core stdio exited with 2: it is too old")
        XCTAssertFalse(error.plainText.contains("HubError"))
    }

    func testAnotherErrorKeepsItsLocalizedDescription() {
        let error = NSError(domain: "test", code: 1, userInfo: [NSLocalizedDescriptionKey: "plain words"])
        XCTAssertEqual(error.plainText, "plain words")
    }
}
