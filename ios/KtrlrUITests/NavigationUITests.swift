import XCTest

/// The tree's header, the sidebar and the pages it leads to. The first two tests need no hub: the header and the sidebar work without one.
/// The others need a scratch hub with a seeded session: TEST_RUNNER_KTRLR_POKE_DAEMON, _CORE and TEST_RUNNER_POKE_SESSION (a session that
/// opens a terminal); they are skipped without them. Every wait is on something the app shows, never on time.
final class NavigationUITests: XCTestCase {
    private func launchWithoutHub() -> XCUIApplication {
        let app = XCUIApplication()
        app.launchEnvironment = ["KTRLR_RESET_DEVICES": "1"]
        app.launch()
        return app
    }

    private func launchWithHub() throws -> (app: XCUIApplication, session: String) {
        let env = ProcessInfo.processInfo.environment
        guard let daemon = env["KTRLR_POKE_DAEMON"], let core = env["KTRLR_POKE_CORE"], let session = env["POKE_SESSION"] else {
            throw XCTSkip("needs a poke hub with a seeded session: see the comment of NavigationUITests")
        }
        let app = XCUIApplication()
        app.launchEnvironment = ["KTRLR_POKE_DAEMON": daemon, "KTRLR_POKE_CORE": core]
        app.launch()
        return (app, session)
    }

    func testTheSidebarOpensSettingsAndTheEdgeSwipeGoesBackToTheTree() {
        continueAfterFailure = false
        let app = launchWithoutHub()
        app.openSettings()
        app.swipeFromLeftEdge()
        app.waitUntilGone(app.buttons["page-back"], "an edge swipe from the left goes back to the tree")
        XCTAssertTrue(app.buttons["sidebar"].waitForExistence(timeout: 30), "the tree is back")
        XCTAssertFalse(app.buttons["sidebar-settings"].exists, "the sidebar is closed after a pick")
    }

    func testAnEdgeSwipeOnTheTreeOpensTheSidebarAndATapOnTheScrimClosesIt() {
        continueAfterFailure = false
        let app = launchWithoutHub()
        XCTAssertTrue(app.buttons["sidebar"].waitForExistence(timeout: 30), "the tree has its header")
        app.swipeFromLeftEdge()
        let settings = app.buttons["sidebar-settings"]
        XCTAssertTrue(settings.waitForExistence(timeout: 30), "an edge swipe opens the sidebar")
        for row in ["sidebar-needs-you", "sidebar-sessions", "sidebar-machines"] {
            XCTAssertGreaterThanOrEqual(app.buttons[row].frame.height, 44, "\(row) is a full target")
        }
        app.buttons["sidebar-scrim"].coordinate(withNormalizedOffset: CGVector(dx: 0.95, dy: 0.5)).tap()
        app.waitUntilGone(settings, "a tap on the scrim closes the sidebar")
    }

    func testTheSidebarOpensNeedsYouAndBackReturnsToTheTree() {
        continueAfterFailure = false
        let app = launchWithoutHub()
        app.openSidebar()
        app.buttons["sidebar-needs-you"].tap()
        let back = app.buttons["page-back"]
        XCTAssertTrue(back.waitForExistence(timeout: 30), "the Needs you page opens under its own header")
        back.tap()
        app.waitUntilGone(back, "back closes the page")
        XCTAssertTrue(app.buttons["sidebar"].waitForExistence(timeout: 30), "the tree is back")
    }

    func testAPullShowsTheFilterAndCancelHidesIt() throws {
        let (app, _) = try launchWithHub()
        continueAfterFailure = false
        app.waitUntilConnected()
        XCTAssertFalse(app.textFields["filter"].exists, "the filter is hidden at rest")
        let field = app.pullToFilter()
        field.tap()
        field.typeText("zz")
        let cancel = app.buttons["filter-cancel"]
        XCTAssertTrue(cancel.waitForExistence(timeout: 30), "Cancel shows while the field has text")
        cancel.tap()
        app.waitUntilGone(field, "Cancel hides the filter row")
    }

    func testTheEdgeSwipeOnAPushedSessionGoesBackAndDoesNotOpenTheSidebar() throws {
        let (app, session) = try launchWithHub()
        continueAfterFailure = false
        let row = app.buttons["session-\(session)"]
        XCTAssertTrue(row.waitForExistence(timeout: 60), "the seeded session is listed")
        row.tap()
        let title = app.waitForBranchTitle(session)
        app.swipeFromLeftEdge()
        app.waitUntilGone(title, "the edge swipe goes back to the tree")
        XCTAssertTrue(row.waitForExistence(timeout: 30), "the tree is back")
        XCTAssertFalse(app.buttons["sidebar-settings"].exists, "the sidebar did not open")
    }
}
