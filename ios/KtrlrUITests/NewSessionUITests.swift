import XCTest

/// New session against a scratch hub: the sheet opens on the hub's most recent repository, Create starts a session there and the
/// app lands in it, and a remote that cannot be cloned shows the run's reason in the form.
/// Needs TEST_RUNNER_KTRLR_POKE_DAEMON, _CORE, TEST_RUNNER_POKE_SHOT_DIR, TEST_RUNNER_POKE_NEW_REPO (the label of a repository
/// the hub lists and can clone) and TEST_RUNNER_POKE_BAD_REMOTE (a remote no clone can reach, such as a file:// URL of a folder
/// that does not exist); skipped without them. Every wait is on something the app shows, never on time.
final class NewSessionUITests: XCTestCase {
    private struct Hub {
        let daemon: String
        let core: String
        let shots: String
    }

    private func hub() throws -> Hub {
        let env = ProcessInfo.processInfo.environment
        guard let daemon = env["KTRLR_POKE_DAEMON"], let core = env["KTRLR_POKE_CORE"], let shots = env["POKE_SHOT_DIR"] else {
            throw XCTSkip("needs a poke hub: see the comment of NewSessionUITests")
        }
        return Hub(daemon: daemon, core: core, shots: shots)
    }

    private func launch(_ hub: Hub) -> XCUIApplication {
        continueAfterFailure = false
        let app = XCUIApplication()
        app.launchEnvironment = ["KTRLR_POKE_DAEMON": hub.daemon, "KTRLR_POKE_CORE": hub.core]
        app.launch()
        app.waitUntilConnected()
        return app
    }

    func testCreateStartsASessionOnTheRepositoryAndOpensIt() throws {
        let hub = try hub()
        guard let repo = ProcessInfo.processInfo.environment["POKE_NEW_REPO"] else { throw XCTSkip("needs POKE_NEW_REPO") }
        let app = launch(hub)

        try save(app, hub.shots, "new-session-button.png")
        app.buttons["new"].tap()
        app.buttons["new-session"].tap()
        let repoRow = app.buttons["new-session-repo"]
        XCTAssertTrue(repoRow.waitForExistence(timeout: 30), "the repositories of the hub are read")
        try save(app, hub.shots, "new-session.png")

        repoRow.tap()
        let choice = app.buttons["new-session-repo-\(repo)"]
        XCTAssertTrue(choice.waitForExistence(timeout: 30), "the repository is listed")
        try save(app, hub.shots, "new-session-repos.png")
        choice.tap()

        let name = "phone-\(Int(Date().timeIntervalSince1970) % 100_000)"
        let nameField = app.textFields["new-session-name"]
        XCTAssertTrue(nameField.waitForExistence(timeout: 30))
        nameField.tap()
        nameField.typeText(name)
        let create = app.buttons["new-session-create"]
        let isInView = expectation(for: NSPredicate { _, _ in nameField.frame.maxY <= create.frame.minY }, evaluatedWith: app)
        XCTAssertEqual(XCTWaiter().wait(for: [isInView], timeout: 10), .completed, "the name shows above the buttons while it is typed")
        let prompt = app.descendants(matching: .any)["new-session-prompt"].firstMatch
        app.waitUntilStill(prompt)
        prompt.tap()
        prompt.typeText("Say hello from the phone")
        try save(app, hub.shots, "new-session-filled.png")

        app.buttons["new-session-create"].tap()
        app.waitForBranchTitle(name, timeout: 120)
        let landed = app.descendants(matching: .any).matching(NSPredicate(format: "identifier == 'terminal' OR identifier == 'chat-composer'")).firstMatch
        XCTAssertTrue(landed.waitForExistence(timeout: 60), "the session shows its default view")
        try save(app, hub.shots, "new-session-opened.png")
    }

    /// Needs TEST_RUNNER_POKE_PAST_ID, a conversation the hub's default agent has in POKE_NEW_REPO and no session runs.
    func testAPickedConversationNamesTheSessionAndGoesOnInIt() throws {
        let hub = try hub()
        let env = ProcessInfo.processInfo.environment
        guard let repo = env["POKE_NEW_REPO"], let past = env["POKE_PAST_ID"] else { throw XCTSkip("needs POKE_NEW_REPO and POKE_PAST_ID") }
        let app = launch(hub)

        app.buttons["new"].tap()
        app.buttons["new-session"].tap()
        let repoRow = app.buttons["new-session-repo"]
        XCTAssertTrue(repoRow.waitForExistence(timeout: 30))
        repoRow.tap()
        let choice = app.buttons["new-session-repo-\(repo)"]
        XCTAssertTrue(choice.waitForExistence(timeout: 30))
        choice.tap()

        let conversation = app.buttons["new-session-conversation"]
        XCTAssertTrue(conversation.waitForExistence(timeout: 30))
        conversation.tap()
        let row = app.buttons["new-session-conversation-\(past)"]
        XCTAssertTrue(row.waitForExistence(timeout: 30), "the past conversation is listed")
        try save(app, hub.shots, "new-session-conversations.png")
        row.tap()

        XCTAssertTrue(app.buttons["new-session-create"].waitForExistence(timeout: 30))
        try save(app, hub.shots, "new-session-resume.png")
        let name = app.textFields["new-session-name"].placeholderValue ?? ""
        app.buttons["new-session-create"].tap()
        app.waitForBranchTitle(name, timeout: 120)
        try save(app, hub.shots, "new-session-resumed.png")

        app.terminate()
        app.launch()
        app.waitUntilConnected()
        app.buttons["new"].tap()
        app.buttons["new-session"].tap()
        XCTAssertTrue(conversation.waitForExistence(timeout: 30))
        conversation.tap()
        XCTAssertTrue(row.waitForExistence(timeout: 30))
        XCTAssertFalse(row.isEnabled, "a conversation that runs cannot be picked again")
        try save(app, hub.shots, "new-session-conversation-running.png")
    }

    func testARemoteThatCannotBeClonedShowsWhyInTheForm() throws {
        let hub = try hub()
        guard let remote = ProcessInfo.processInfo.environment["POKE_BAD_REMOTE"] else { throw XCTSkip("needs POKE_BAD_REMOTE") }
        let app = launch(hub)

        app.buttons["new"].tap()
        app.buttons["new-session"].tap()
        let repoRow = app.buttons["new-session-repo"]
        XCTAssertTrue(repoRow.waitForExistence(timeout: 30))
        repoRow.tap()
        let search = app.searchFields.firstMatch
        XCTAssertTrue(search.waitForExistence(timeout: 30))
        search.tap()
        search.typeText(remote)
        let typed = app.buttons["new-session-repo-typed"]
        XCTAssertTrue(typed.waitForExistence(timeout: 30), "a typed remote is offered as it is")
        try save(app, hub.shots, "new-session-typed-remote.png")
        typed.tap()

        let nameField = app.textFields["new-session-name"]
        XCTAssertTrue(nameField.waitForExistence(timeout: 30))
        nameField.tap()
        nameField.typeText("phone-bad-\(Int(Date().timeIntervalSince1970) % 100_000)")
        app.buttons["new-session-create"].tap()

        let status = app.staticTexts["new-session-status"]
        let failed = expectation(for: NSPredicate(format: "label CONTAINS 'did not start'"), evaluatedWith: status)
        XCTAssertEqual(XCTWaiter().wait(for: [failed], timeout: 120), .completed, "the form says why the create failed")
        XCTAssertTrue(app.buttons["new-session-create"].exists, "the sheet stays up for another try")
        try save(app, hub.shots, "new-session-failed.png")
    }

    private func save(_ app: XCUIApplication, _ directory: String, _ name: String) throws {
        try app.screenshot().pngRepresentation.write(to: URL(fileURLWithPath: directory).appendingPathComponent(name))
    }
}
