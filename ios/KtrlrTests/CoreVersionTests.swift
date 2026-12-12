import KtrlrCore
import XCTest

final class CoreVersionTests: XCTestCase {
    func testVersionNamesTheProtocolGeneration() {
        // XCTestCase has its own `version`, so the core's function is named through its module.
        let core = KtrlrCore.version()
        XCTAssertFalse(core.isEmpty)
        XCTAssertTrue(core.contains("proto"))
    }
}
