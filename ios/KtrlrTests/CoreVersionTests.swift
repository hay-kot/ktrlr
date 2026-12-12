import KtrlrCore
import XCTest

final class CoreVersionTests: XCTestCase {
    func testVersionNamesTheProtocolGeneration() {
        // XCTestCase has its own `version`, so the core's function is named through its module.
        let core = KtrlrCore.version()
        XCTAssertFalse(core.isEmpty)
        XCTAssertTrue(core.contains("proto"))
    }

    func testVtProbeReadsStyledTextBack() {
        let rows = vtProbe(bytes: Data("hello\u{1b}[31m red\u{1b}[0m".utf8), cols: 20, rows: 3)
        XCTAssertEqual(rows.count, 3)
        XCTAssertTrue(rows[0].contains("hello red"))
    }
}
