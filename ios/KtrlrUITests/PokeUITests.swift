import XCTest

/// Drives the poke build against a hub the caller started (scripts/ios-poke with scratch settings). It needs
/// TEST_RUNNER_KTRLR_POKE_DAEMON, TEST_RUNNER_KTRLR_POKE_CORE and TEST_RUNNER_POKE_SHOT_DIR, and is skipped without them.
final class PokeUITests: XCTestCase {
    func testPickATerminalAndTypeIntoIt() throws {
        let env = ProcessInfo.processInfo.environment
        guard let daemon = env["KTRLR_POKE_DAEMON"], let core = env["KTRLR_POKE_CORE"], let shots = env["POKE_SHOT_DIR"] else {
            throw XCTSkip("needs a poke hub: set TEST_RUNNER_KTRLR_POKE_DAEMON, _CORE and TEST_RUNNER_POKE_SHOT_DIR")
        }
        let fixture = env["POKE_FIXTURE_NAME"] ?? "bash fixture.sh"

        let app = XCUIApplication()
        app.launchEnvironment = ["KTRLR_POKE_DAEMON": daemon, "KTRLR_POKE_CORE": core]
        app.launch()

        let row = app.buttons["terminal-\(fixture)"]
        XCTAssertTrue(row.waitForExistence(timeout: 60), "the fixture terminal is listed")
        try save(app, shots, "poke-sessions.png")
        row.tap()

        XCTAssertTrue(app.navigationBars[fixture].waitForExistence(timeout: 30), "the terminal screen opens")
        app.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.5)).tap()
        let two = app.buttons["key-2"]
        XCTAssertTrue(two.waitForExistence(timeout: 30), "the key row shows with the keyboard")
        sleepUntilFrameSettles()
        try save(app, shots, "poke-terminal.png")
        two.tap()
        sleepUntilFrameSettles()
        try save(app, shots, "poke-typed.png")
        app.buttons["fit"].tap()
        sleepUntilFrameSettles()
        try save(app, shots, "poke-fit.png")
    }

    /// The terminal draws without any element to wait on, so this is the one timed wait: the frame tick after output.
    private func sleepUntilFrameSettles() {
        Thread.sleep(forTimeInterval: 3)
    }

    private func save(_ app: XCUIApplication, _ directory: String, _ name: String) throws {
        let png = app.screenshot().pngRepresentation
        try png.write(to: URL(fileURLWithPath: directory).appendingPathComponent(name))
    }
}
