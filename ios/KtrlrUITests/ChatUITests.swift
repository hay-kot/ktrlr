import XCTest

/// The chat against a scratch hub whose sessions run a made-up claude (see the comment on each variable): a transcript with an
/// edit that has a long diff, a test run and a shell tool, a session that waits on a permission, one that works until stopped, and
/// one in the terminal view. Needs TEST_RUNNER_KTRLR_POKE_DAEMON, _CORE, TEST_RUNNER_POKE_SHOT_DIR, TEST_RUNNER_POKE_CHAT_SESSION,
/// _ASK_SESSION, _SLOW_SESSION and _TERMINAL_SESSION (names); skipped without them. Every wait is on something the app shows.
final class ChatUITests: XCTestCase {
    func testReadATranscriptSendAMessageAnswerAnAskStopATurnAndSwitchToTheTerminal() throws {
        let env = ProcessInfo.processInfo.environment
        guard let daemon = env["KTRLR_POKE_DAEMON"], let core = env["KTRLR_POKE_CORE"], let shots = env["POKE_SHOT_DIR"],
            let chat = env["POKE_CHAT_SESSION"], let ask = env["POKE_ASK_SESSION"], let slow = env["POKE_SLOW_SESSION"], let terminalSession = env["POKE_TERMINAL_SESSION"]
        else {
            throw XCTSkip("needs a poke hub with chat sessions: see the comment of ChatUITests")
        }
        continueAfterFailure = false
        let app = XCUIApplication()
        app.launchEnvironment = ["KTRLR_POKE_DAEMON": daemon, "KTRLR_POKE_CORE": core]
        app.launch()

        // A session with a conversation opens on Chat.
        let row = app.buttons["session-\(chat)"]
        XCTAssertTrue(row.waitForExistence(timeout: 60), "the chat session is listed")
        try waitFor(row, "isEnabled == true", "the hub is live, so the row opens")
        row.tap()
        let composer = any(app, "chat-composer")
        XCTAssertTrue(composer.waitForExistence(timeout: 60), "the session opens on Chat")
        XCTAssertTrue(app.buttons["view-chat"].isSelected, "the Chat chip is the selected one")
        let last = app.staticTexts.matching(NSPredicate(format: "label CONTAINS 'Migration and model are in'")).firstMatch
        XCTAssertTrue(last.waitForExistence(timeout: 30), "the transcript ends on the agent's last answer")
        try save(app, shots, "chat.png")

        // A tool call is one line; a tap opens its output.
        let bash = any(app, "chat-tool-toolu_bash")
        XCTAssertTrue(bash.waitForExistence(timeout: 30), "the test run is a one-line row")
        XCTAssertFalse(any(app, "chat-tool-body-toolu_bash").exists, "it is collapsed")
        bash.tap()
        XCTAssertTrue(any(app, "chat-tool-body-toolu_bash").waitForExistence(timeout: 30), "a tap opens it")
        XCTAssertTrue(app.staticTexts.matching(NSPredicate(format: "label CONTAINS '41 passed'")).firstMatch.waitForExistence(timeout: 30), "with the test output")
        try save(app, shots, "chat-tool-expanded.png")
        bash.tap()
        try waitFor(any(app, "chat-tool-body-toolu_bash"), "exists == false", "a second tap closes it")

        // An edit opens as a diff cut at 40 lines. The long diff makes the transcript scroll, so the end is out of view.
        let edit = any(app, "chat-tool-toolu_edit")
        XCTAssertTrue(edit.waitForExistence(timeout: 30), "the long edit is a one-line row with its counts")
        edit.tap()
        XCTAssertTrue(any(app, "chat-diff-file").waitForExistence(timeout: 30), "the diff shows inline")
        var swipes = 0
        while !edit.isHittable && swipes < 12 {
            app.swipeDown()
            swipes += 1
        }
        XCTAssertTrue(edit.isHittable, "scrolled up to the edit")
        XCTAssertTrue(any(app, "chat-jump").waitForExistence(timeout: 30), "away from the end, the jump to latest button shows")
        try save(app, shots, "chat-diff.png")
        any(app, "chat-jump").tap()
        try waitFor(any(app, "chat-jump"), "exists == false", "the jump button goes when the end is in view")
        let more = app.staticTexts["17 more lines"]
        swipes = 0
        while !more.isHittable && swipes < 12 {
            app.swipeDown()
            swipes += 1
        }
        XCTAssertTrue(more.isHittable, "the diff says how many lines it cut")

        // A message goes out and shows when the daemon's item arrives.
        composer.tap()
        composer.typeText("hello from the phone")
        let send = app.buttons["chat-send"]
        try waitFor(send, "isEnabled == true", "text in the box enables Send")
        send.tap()
        XCTAssertTrue(app.staticTexts["hello from the phone"].waitForExistence(timeout: 60), "the message shows in the transcript")
        let reply = app.staticTexts.matching(NSPredicate(format: "label CONTAINS 'Got it. I will look at that now.'")).firstMatch
        XCTAssertTrue(reply.waitForExistence(timeout: 60), "and the agent's answer follows")
        try waitFor(send, "isEnabled == false", "the box is empty again, so Send is off")
        try save(app, shots, "chat-sent.png")

        // The Terminal chip opens the session's terminal in place, and Chat comes back.
        app.buttons["view-terminal-shell"].tap()
        XCTAssertTrue(any(app, "terminal").waitForExistence(timeout: 60), "the terminal opens")
        XCTAssertFalse(composer.exists, "Chat is gone while the terminal shows")
        app.buttons["view-chat"].tap()
        XCTAssertTrue(composer.waitForExistence(timeout: 30), "Chat is back")
        app.navigationBars.buttons.element(boundBy: 0).tap()

        // A permission request docks above the composer; one tap answers it.
        let askRow = app.buttons["session-\(ask)"]
        XCTAssertTrue(askRow.waitForExistence(timeout: 30))
        askRow.tap()
        XCTAssertTrue(any(app, "chat-ask").waitForExistence(timeout: 60), "the ask is docked")
        XCTAssertTrue(app.staticTexts["Allow Bash: rm -rf build"].exists, "it names the tool and its input")
        let allow = any(app, "chat-ask-option-1")
        XCTAssertGreaterThanOrEqual(allow.frame.height, 44, "a target of at least 44 pt")
        try save(app, shots, "chat-ask.png")
        allow.tap()
        XCTAssertTrue(app.staticTexts.matching(NSPredicate(format: "label CONTAINS 'Build folder is gone'")).firstMatch.waitForExistence(timeout: 60), "the agent goes on")
        try waitFor(any(app, "chat-ask"), "exists == false", "the dock leaves with the answer")
        app.navigationBars.buttons.element(boundBy: 0).tap()

        // A working turn shows Stop.
        let slowRow = app.buttons["session-\(slow)"]
        XCTAssertTrue(slowRow.waitForExistence(timeout: 30))
        slowRow.tap()
        let stop = any(app, "chat-stop")
        XCTAssertTrue(stop.waitForExistence(timeout: 60), "a working agent shows Stop")
        stop.tap()
        try waitFor(any(app, "chat-activity"), "exists == false", "the turn stops and the live line goes")
        app.navigationBars.buttons.element(boundBy: 0).tap()

        // A session in the terminal view opens on its terminal; Chat is off.
        let terminalRow = app.buttons["session-\(terminalSession)"]
        XCTAssertTrue(terminalRow.waitForExistence(timeout: 30))
        terminalRow.tap()
        XCTAssertTrue(any(app, "terminal").waitForExistence(timeout: 60), "the terminal view opens on the terminal")
        XCTAssertFalse(app.buttons["view-chat"].exists, "there is no chat to switch to, so no chip row")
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
