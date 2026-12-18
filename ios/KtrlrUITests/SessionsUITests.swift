import XCTest

/// The tree against a scratch hub that has the sessions named in the environment (a repo session, its lane, and one outside
/// that lane): the tree renders, a pull shows the filter and a lane in its menu narrows the tree, a tap opens the session's terminal under a header of at least
/// 48 pt, an edge swipe goes back, and Settings lists the hub's machines.
/// Needs TEST_RUNNER_KTRLR_POKE_DAEMON, _CORE, TEST_RUNNER_POKE_SHOT_DIR, TEST_RUNNER_POKE_SESSION (the session that opens a
/// terminal), TEST_RUNNER_POKE_OTHER_SESSION (one outside the lane) and TEST_RUNNER_POKE_LANE (a tag of the first one); skipped
/// without them. Every wait is on something the app shows, never on time.
final class SessionsUITests: XCTestCase {
    func testTheListFiltersByLaneAndATapOpensTheTerminal() throws {
        let env = ProcessInfo.processInfo.environment
        guard let daemon = env["KTRLR_POKE_DAEMON"], let core = env["KTRLR_POKE_CORE"], let shots = env["POKE_SHOT_DIR"],
            let session = env["POKE_SESSION"], let other = env["POKE_OTHER_SESSION"], let lane = env["POKE_LANE"]
        else {
            throw XCTSkip("needs a poke hub with seeded sessions: see the comment of SessionsUITests")
        }
        continueAfterFailure = false
        let app = XCUIApplication()
        app.launchEnvironment = ["KTRLR_POKE_DAEMON": daemon, "KTRLR_POKE_CORE": core]
        app.launch()

        let row = app.buttons["session-\(session)"]
        let otherRow = app.buttons["session-\(other)"]
        XCTAssertTrue(row.waitForExistence(timeout: 60), "the seeded session is listed")
        XCTAssertTrue(otherRow.waitForExistence(timeout: 30), "so is the one outside the lane")
        app.waitUntilConnected()
        try save(app, shots, "sessions.png")

        XCTAssertFalse(app.textFields["filter"].exists, "the filter is hidden at rest")
        app.pullToFilter()
        let filterMenu = app.buttons["filter-menu"]
        XCTAssertTrue(filterMenu.waitForExistence(timeout: 30), "the filter menu is in the filter row")
        filterMenu.tap()
        let token = lane.contains(" ") ? "tag:\"\(lane)\"" : "tag:\(lane)"
        let laneChoice = app.buttons.matching(NSPredicate(format: "identifier ==[c] %@", "filter-\(token)")).firstMatch
        XCTAssertTrue(laneChoice.waitForExistence(timeout: 30), "the lane is in the filter menu")
        laneChoice.tap()
        try waitFor(otherRow, "exists == false", "the session outside the lane drops out")
        XCTAssertTrue(row.exists, "the session in the lane stays")
        let clear = app.buttons["filter-clear"]
        XCTAssertTrue(clear.exists, "the filter field holds the token and offers to clear it")
        try save(app, shots, "sessions-filter.png")

        clear.tap()
        XCTAssertTrue(otherRow.waitForExistence(timeout: 30), "clearing the filter brings it back")

        row.tap()
        let title = app.waitForBranchTitle(session)
        XCTAssertGreaterThanOrEqual(title.frame.height, 48, "the header is a target of at least 48 pt")
        let terminal = app.descendants(matching: .any)["terminal"]
        XCTAssertTrue(terminal.waitForExistence(timeout: 60), "the session's terminal opens")
        try save(app, shots, "session-terminal.png")

        app.coordinate(withNormalizedOffset: CGVector(dx: 0.01, dy: 0.5)).press(forDuration: 0.1, thenDragTo: app.coordinate(withNormalizedOffset: CGVector(dx: 0.8, dy: 0.5)))
        app.waitUntilGone(title, "an edge swipe from the left goes back to the tree")
        XCTAssertTrue(row.waitForExistence(timeout: 30), "the tree is back")

        app.openSettings()
        app.buttons["settings-machines"].tap()
        let machine = app.descendants(matching: .any)["machine-local"]
        XCTAssertTrue(machine.waitForExistence(timeout: 30), "Settings lists the hub under Machines")
        try save(app, shots, "machines.png")
    }

    private func waitFor(_ element: XCUIElement, _ format: String, _ message: String) throws {
        let satisfied = expectation(for: NSPredicate(format: format), evaluatedWith: element)
        XCTAssertEqual(XCTWaiter().wait(for: [satisfied], timeout: 60), .completed, message)
    }

    private func save(_ app: XCUIApplication, _ directory: String, _ name: String) throws {
        try app.screenshot().pngRepresentation.write(to: URL(fileURLWithPath: directory).appendingPathComponent(name))
    }
}
