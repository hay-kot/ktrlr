import XCTest

/// New terminal against a scratch hub: the + menu opens the sheet, a typed folder starts a shell there, the app lands in it, and
/// the terminal shows under Terminals. A folder that does not exist shows why in the form.
/// Needs TEST_RUNNER_KTRLR_POKE_DAEMON, _CORE, TEST_RUNNER_POKE_SHOT_DIR and TEST_RUNNER_POKE_FOLDER (a folder of the hub's
/// machine); skipped without them. Every wait is on something the app shows, never on time.
final class NewTerminalUITests: XCTestCase {
    private func launch() throws -> (app: XCUIApplication, shots: String, folder: String) {
        let env = ProcessInfo.processInfo.environment
        guard let daemon = env["KTRLR_POKE_DAEMON"], let core = env["KTRLR_POKE_CORE"], let shots = env["POKE_SHOT_DIR"], let folder = env["POKE_FOLDER"] else {
            throw XCTSkip("needs a poke hub: see the comment of NewTerminalUITests")
        }
        continueAfterFailure = false
        let app = XCUIApplication()
        app.launchEnvironment = ["KTRLR_POKE_DAEMON": daemon, "KTRLR_POKE_CORE": core]
        app.launch()
        app.waitUntilConnected()
        return (app, shots, folder)
    }

    private func pick(folder: String, in app: XCUIApplication) {
        let row = app.buttons["new-terminal-folder"]
        XCTAssertTrue(row.waitForExistence(timeout: 30))
        row.tap()
        let search = app.searchFields.firstMatch
        XCTAssertTrue(search.waitForExistence(timeout: 30))
        search.tap()
        search.typeText(folder)
        let typed = app.buttons["new-terminal-folder-typed"]
        XCTAssertTrue(typed.waitForExistence(timeout: 30), "a typed path is offered as it is")
    }

    func testATypedFolderStartsAShellThatOpensAndIsListed() throws {
        let (app, shots, folder) = try launch()
        app.buttons["new"].tap()
        let item = app.buttons["new-terminal"]
        XCTAssertTrue(item.waitForExistence(timeout: 30))
        try save(app, shots, "new-menu.png")
        item.tap()
        XCTAssertTrue(app.buttons["new-terminal-start"].waitForExistence(timeout: 30))
        try save(app, shots, "new-terminal.png")
        pick(folder: folder, in: app)
        try save(app, shots, "new-terminal-folder.png")
        app.buttons["new-terminal-folder-typed"].tap()
        let start = app.buttons["new-terminal-start"]
        XCTAssertTrue(start.waitForExistence(timeout: 30))
        start.tap()

        let terminal = app.descendants(matching: .any)["terminal"]
        XCTAssertTrue(terminal.waitForExistence(timeout: 60), "the sheet closes and the terminal opens")
        try save(app, shots, "new-terminal-opened.png")
        app.navigationBars.buttons.firstMatch.tap()
        let listed = app.descendants(matching: .any).matching(NSPredicate(format: "identifier BEGINSWITH 'terminal-'")).firstMatch
        XCTAssertTrue(listed.waitForExistence(timeout: 60), "it shows under Terminals")
        try save(app, shots, "new-terminal-listed.png")
    }

    func testAFolderThatIsNotThereShowsWhyInTheForm() throws {
        let (app, shots, folder) = try launch()
        app.buttons["new"].tap()
        app.buttons["new-terminal"].tap()
        pick(folder: folder + "/no-such-folder", in: app)
        app.buttons["new-terminal-folder-typed"].tap()
        let start = app.buttons["new-terminal-start"]
        XCTAssertTrue(start.waitForExistence(timeout: 30))
        start.tap()
        let status = app.staticTexts["new-terminal-status"]
        XCTAssertTrue(status.waitForExistence(timeout: 60))
        XCTAssertTrue(status.label.contains("no-such-folder"), status.label)
        try save(app, shots, "new-terminal-failed.png")
    }

    private func save(_ app: XCUIApplication, _ directory: String, _ name: String) throws {
        try app.screenshot().pngRepresentation.write(to: URL(fileURLWithPath: directory).appendingPathComponent(name))
    }
}
