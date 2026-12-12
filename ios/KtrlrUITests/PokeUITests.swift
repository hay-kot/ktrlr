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
        var swipes = 0
        // A long list renders lazily: the terminals section sits under every session.
        while !row.waitForExistence(timeout: 5) && swipes < 12 {
            app.swipeUp()
            swipes += 1
        }
        XCTAssertTrue(row.exists, "the fixture terminal is listed")
        try save(app, shots, "poke-sessions.png")
        row.tap()

        XCTAssertTrue(app.navigationBars[fixture].waitForExistence(timeout: 30), "the terminal screen opens")
        let terminal = app.descendants(matching: .any)["terminal"]
        try waitForText("Catalog first", in: terminal)
        try save(app, shots, "poke-terminal-fit.png")
        terminal.tap()
        let two = app.buttons["key-2"]
        XCTAssertTrue(two.waitForExistence(timeout: 30), "the key row shows with the keyboard")
        two.tap()
        try waitForText("chose 2", in: terminal)
        try save(app, shots, "poke-typed.png")
    }

    /// Opens the terminal and holds it until the app leaves the foreground, so a script can watch what the core does with the
    /// terminal's size when the app goes to the background or is killed. Skipped without TEST_RUNNER_POKE_READY_FILE.
    func testHoldTheTerminalOpenUntilTheAppLeaves() throws {
        let env = ProcessInfo.processInfo.environment
        guard let daemon = env["KTRLR_POKE_DAEMON"], let core = env["KTRLR_POKE_CORE"], let ready = env["POKE_READY_FILE"] else {
            throw XCTSkip("needs a poke hub and TEST_RUNNER_POKE_READY_FILE")
        }
        let app = XCUIApplication()
        app.launchEnvironment = ["KTRLR_POKE_DAEMON": daemon, "KTRLR_POKE_CORE": core]
        app.launch()
        app.buttons["terminal-\(env["POKE_FIXTURE_NAME"] ?? "bash fixture.sh")"].tap()
        try waitForText("Catalog first", in: app.descendants(matching: .any)["terminal"])
        try Data().write(to: URL(fileURLWithPath: ready))
        XCTAssertTrue(app.wait(for: .runningBackground, timeout: 120), "the app left the foreground")
    }

    /// The terminal's visible text is its accessibility value; the wait ends when it holds the text.
    private func waitForText(_ text: String, in terminal: XCUIElement) throws {
        let holdsText = expectation(for: NSPredicate(format: "value CONTAINS %@", text), evaluatedWith: terminal)
        XCTAssertEqual(XCTWaiter().wait(for: [holdsText], timeout: 60), .completed, "the terminal shows \(text)")
    }

    private func save(_ app: XCUIApplication, _ directory: String, _ name: String) throws {
        let png = app.screenshot().pngRepresentation
        try png.write(to: URL(fileURLWithPath: directory).appendingPathComponent(name))
    }
}
