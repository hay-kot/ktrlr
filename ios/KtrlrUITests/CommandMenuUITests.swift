import XCTest

/// The composer's command menu against a scratch hub whose sessions run made-up agents in the conversation view: a claude that lists
/// its slash commands when it starts (scripts/demo/conversation/stream-claude.py) and a codex app server that lists skills. Needs the
/// poke variables, TEST_RUNNER_POKE_SHOT_DIR and TEST_RUNNER_POKE_CLAUDE_SESSION and _CODEX_SESSION (session names); skipped without them.
final class CommandMenuUITests: XCTestCase {
    func testSlashOpensTheAgentsCommandsFiltersAsYouTypeAndATapFillsTheDraft() throws {
        let env = ProcessInfo.processInfo.environment
        guard let daemon = env["KTRLR_POKE_DAEMON"], let core = env["KTRLR_POKE_CORE"], let shots = env["POKE_SHOT_DIR"],
            let claude = env["POKE_CLAUDE_SESSION"], let codex = env["POKE_CODEX_SESSION"]
        else {
            throw XCTSkip("needs a poke hub with claude and codex chat sessions: see the comment of CommandMenuUITests")
        }
        continueAfterFailure = false
        let app = XCUIApplication()
        app.launchEnvironment = ["KTRLR_POKE_DAEMON": daemon, "KTRLR_POKE_CORE": core]
        app.launch()

        // claude: `/` lists its commands; letters narrow them; a tap puts the command in the draft with a space after.
        let composer = try openChat(app, session: claude)
        composer.tap()
        composer.typeText("/")
        XCTAssertTrue(any(app, "command-menu").waitForExistence(timeout: 30), "a slash opens the menu")
        XCTAssertTrue(any(app, "command-compact").waitForExistence(timeout: 30), "it lists claude's commands")
        // timing: the composer's 0.3 s expand runs while the menu appears; the picture waits it out, no check depends on it.
        _ = XCTWaiter.wait(for: [XCTestExpectation(description: "the expand settles")], timeout: 0.6)
        try save(app, shots, "command-menu-claude.png")
        composer.typeText("rev")
        try waitFor(any(app, "command-compact"), "exists == false", "typing narrows the list")
        XCTAssertTrue(any(app, "command-review").exists, "and keeps what matches")
        try save(app, shots, "command-menu-claude-filtered.png")
        any(app, "command-review").tap()
        try waitFor(composer, "value == '/review '", "a tap fills the draft and leaves the cursor after the name")
        XCTAssertFalse(any(app, "command-menu").exists, "the menu closes once the draft has more than the command")
        try save(app, shots, "command-menu-claude-picked.png")
        app.navigationBars.buttons.element(boundBy: 0).tap()

        // codex: `/` lists its `$` skills too, and a tap inserts the skill's own `$name`.
        let codexComposer = try openChat(app, session: codex)
        codexComposer.tap()
        codexComposer.typeText("/")
        XCTAssertTrue(any(app, "command-menu").waitForExistence(timeout: 30), "a slash opens the menu")
        let skill = any(app, "command-release-notes")
        XCTAssertTrue(skill.waitForExistence(timeout: 30), "it lists codex's skills")
        try save(app, shots, "command-menu-codex.png")
        skill.tap()
        try waitFor(codexComposer, "value == '$release-notes '", "the skill goes in with codex's mark")
    }

    private func openChat(_ app: XCUIApplication, session: String) throws -> XCUIElement {
        let row = app.buttons["session-\(session)"]
        XCTAssertTrue(row.waitForExistence(timeout: 60), "\(session) is listed")
        try waitFor(row, "isEnabled == true", "the hub is live, so the row opens")
        row.tap()
        let composer = any(app, "chat-composer")
        XCTAssertTrue(composer.waitForExistence(timeout: 60), "\(session) opens on Chat")
        return composer
    }

    private func any(_ app: XCUIApplication, _ id: String) -> XCUIElement {
        app.descendants(matching: .any).matching(identifier: id).element(boundBy: 0)
    }

    private func waitFor(_ element: XCUIElement, _ format: String, _ message: String) throws {
        let satisfied = expectation(for: NSPredicate(format: format), evaluatedWith: element)
        XCTAssertEqual(XCTWaiter().wait(for: [satisfied], timeout: 60), .completed, message)
    }

    private func save(_ app: XCUIApplication, _ directory: String, _ name: String) throws {
        try app.screenshot().pngRepresentation.write(to: URL(fileURLWithPath: directory).appendingPathComponent(name))
    }
}
