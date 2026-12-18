import XCTest

/// The Needs you page against a scratch hub with two blocked sessions: one whose agent draws a numbered menu (a tap sends
/// the digit and the terminal shows what it got) and one that waits on a dialog with no menu (the row opens the terminal). Needs
/// TEST_RUNNER_KTRLR_POKE_DAEMON, _CORE, TEST_RUNNER_POKE_SHOT_DIR, TEST_RUNNER_POKE_ASK_SESSION (the menu session's name) and
/// TEST_RUNNER_POKE_TRUST_SESSION (the other one's); skipped without them. Every wait is on something the app shows, never on time.
final class NeedsYouUITests: XCTestCase {
    func testAnOptionAnswersTheTerminalAndTheBadgeAndTheListFollow() throws {
        let env = ProcessInfo.processInfo.environment
        guard let daemon = env["KTRLR_POKE_DAEMON"], let core = env["KTRLR_POKE_CORE"], let shots = env["POKE_SHOT_DIR"],
            let ask = env["POKE_ASK_SESSION"], let trust = env["POKE_TRUST_SESSION"]
        else {
            throw XCTSkip("needs a poke hub with two blocked sessions: see the comment of NeedsYouUITests")
        }
        continueAfterFailure = false
        let app = XCUIApplication()
        app.launchEnvironment = ["KTRLR_POKE_DAEMON": daemon, "KTRLR_POKE_CORE": core]
        app.launch()

        let waiting = app.buttons["waiting"]
        XCTAssertTrue(waiting.waitForExistence(timeout: 60), "the mark is in the tree's header")
        try waitFor(waiting, "label CONTAINS '2'", "the mark counts both blocked sessions")
        try save(app, shots, "sessions-badge.png")

        waiting.tap()
        let pageBack = app.buttons["page-back"]
        XCTAssertTrue(pageBack.waitForExistence(timeout: 30), "the mark opens the Needs you page: several wait")
        let askRow = app.descendants(matching: .any)["needs-you-\(ask)"]
        XCTAssertTrue(askRow.waitForExistence(timeout: 30), "the menu question is listed")
        XCTAssertTrue(app.descendants(matching: .any)["needs-you-\(trust)"].exists, "so is the dialog")
        XCTAssertTrue(app.staticTexts["Which lands first: PR #88 or the catalog?"].exists, "the question reads as the agent drew it")
        let second = app.buttons.matching(NSPredicate(format: "identifier BEGINSWITH 'needs-option-' AND identifier ENDSWITH '-2'")).firstMatch
        XCTAssertTrue(second.exists, "the menu's second option is a button")
        XCTAssertGreaterThanOrEqual(second.frame.height, 44, "a target of at least 44 pt")
        try save(app, shots, "needs-you.png")

        second.tap()
        XCTAssertTrue(app.staticTexts["Sent"].waitForExistence(timeout: 30), "the row says the answer went")
        try save(app, shots, "needs-you-sent.png")
        try waitFor(askRow, "exists == false", "the answered question leaves the list")

        XCTAssertTrue(app.descendants(matching: .any)["needs-you-\(trust)"].exists, "the dialog is still listed")
        pageBack.tap()
        app.waitUntilGone(pageBack, "the page closes, back on the tree")
        try waitFor(waiting, "label CONTAINS '1'", "the count drops to one: it reads the same source as the list")
        app.buttons["session-\(ask)"].tap()
        let terminal = terminalElement(app)
        XCTAssertTrue(terminal.waitForExistence(timeout: 30), "the terminal opens")
        try waitForText("chose 2", in: terminal)
        app.goBack()

        app.openSidebar()
        app.buttons["sidebar-needs-you"].tap()
        let open = app.buttons.matching(NSPredicate(format: "identifier BEGINSWITH 'needs-open-terminal-'")).firstMatch
        XCTAssertTrue(open.waitForExistence(timeout: 30), "a dialog with no menu opens its terminal")
        open.tap()
        try waitForText("Press any key", in: terminalElement(app))
        XCTAssertTrue(app.branchTitle(trust).exists && app.buttons["session-actions"].exists, "it is the session's terminal, with the session's name and actions")
        terminal.tap()
        let one = app.buttons["key-1"]
        XCTAssertTrue(one.waitForExistence(timeout: 30), "the key row shows with the keyboard")
        app.buttons["key-compose"].tap()
        let cancel = app.buttons["compose-cancel"]
        XCTAssertTrue(cancel.waitForExistence(timeout: 30), "Compose works in a session's terminal too")
        cancel.tap()
        XCTAssertTrue(one.waitForExistence(timeout: 30), "the key row is back")
        one.tap()
        try waitForText("continued", in: terminalElement(app))
        app.goBack()

        XCTAssertTrue(app.staticTexts["Nothing needs you"].waitForExistence(timeout: 60), "nothing needs you once both are answered, and the page stays to say so")
        try save(app, shots, "needs-you-empty.png")
        pageBack.tap()
        app.waitUntilGone(pageBack, "the page closes")
        XCTAssertTrue(app.buttons["session-\(trust)"].exists, "the tree is back")
        app.waitUntilGone(waiting, "no mark while nothing waits")
    }

    /// The terminal on screen. A query by identifier alone would be ambiguous while a page is still leaving.
    private func terminalElement(_ app: XCUIApplication) -> XCUIElement {
        app.descendants(matching: .any).matching(identifier: "terminal").element(boundBy: 0)
    }

    private func waitFor(_ element: XCUIElement, _ format: String, _ message: String) throws {
        let satisfied = expectation(for: NSPredicate(format: format), evaluatedWith: element)
        XCTAssertEqual(XCTWaiter().wait(for: [satisfied], timeout: 60), .completed, message)
    }

    /// The terminal's visible text is its accessibility value.
    private func waitForText(_ text: String, in terminal: XCUIElement) throws {
        try waitFor(terminal, "value CONTAINS %@".replacingOccurrences(of: "%@", with: "'\(text)'"), "the terminal shows \(text): \(String(describing: terminal.value))")
    }

    private func save(_ app: XCUIApplication, _ directory: String, _ name: String) throws {
        try app.screenshot().pngRepresentation.write(to: URL(fileURLWithPath: directory).appendingPathComponent(name))
    }
}
