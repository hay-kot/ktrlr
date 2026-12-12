import XCTest

/// The Sessions tab against a scratch hub that has the sessions named in the environment (a repo session, its lane, and one outside
/// that lane): the list renders, a lane in the Filter menu narrows it, a tap opens the session's terminal, and the Machines tab lists the hub.
/// Needs TEST_RUNNER_KTRLR_POKE_DAEMON, _CORE, TEST_RUNNER_POKE_SHOT_DIR, TEST_RUNNER_POKE_SESSION (the session that opens a
/// terminal), TEST_RUNNER_POKE_OTHER_SESSION (one outside the lane) and TEST_RUNNER_POKE_LANE; skipped without them. Every wait is
/// on something the app shows, never on time.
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
        XCTAssertTrue(app.staticTexts["Connected"].waitForExistence(timeout: 60), "the link capsule says Connected")
        try save(app, shots, "sessions.png")

        let filterMenu = app.buttons["filter-menu"]
        XCTAssertTrue(filterMenu.waitForExistence(timeout: 30), "the Filter control is in the top row")
        filterMenu.tap()
        let laneChip = app.buttons["filter-lane-\(lane)"]
        XCTAssertTrue(laneChip.waitForExistence(timeout: 30), "the lane is in the Filter menu")
        laneChip.tap()
        try waitFor(otherRow, "exists == false", "the session outside the lane drops out")
        XCTAssertTrue(row.exists, "the session in the lane stays")
        XCTAssertTrue(filterMenu.isSelected, "the Filter control shows it is active")
        try save(app, shots, "sessions-filter.png")

        app.buttons["chip-all"].tap()
        XCTAssertTrue(otherRow.waitForExistence(timeout: 30), "All brings it back")

        row.tap()
        XCTAssertTrue(app.navigationBars[session].waitForExistence(timeout: 30), "the session screen opens")
        XCTAssertFalse(app.descendants(matching: .any)["view-chat"].exists, "a terminal-view session with one view has no chip row")
        let terminal = app.descendants(matching: .any)["terminal"]
        XCTAssertTrue(terminal.waitForExistence(timeout: 60), "the session's terminal opens")
        try save(app, shots, "session-terminal.png")

        app.navigationBars.buttons.element(boundBy: 0).tap()
        app.tabBars.buttons["Machines"].tap()
        let machine = app.descendants(matching: .any)["machine-local"]
        XCTAssertTrue(machine.waitForExistence(timeout: 30), "the Machines tab lists the hub")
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
