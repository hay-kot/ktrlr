import XCTest

/// A session's lifecycle against a scratch hub seeded by `fixture/lifecycle-hub.sh`: a long press on a row lists the actions, Stop
/// asks first, a stopped session starts from its own screen, a recycle of a checkout with work at risk is refused with the lists and
/// no way on, and a clean one recycles after its confirm. A name is edited in its row, and a session takes a new agent and a new
/// terminal from its branch. Needs TEST_RUNNER_KTRLR_POKE_DAEMON, _CORE, TEST_RUNNER_POKE_SHOT_DIR and
/// TEST_RUNNER_POKE_LIFECYCLE=1 (the hub is the seeded one); skipped without them. Every wait is on something the app shows, never on time.
final class LifecycleUITests: XCTestCase {
    private func launch() throws -> (app: XCUIApplication, shots: String) {
        let env = ProcessInfo.processInfo.environment
        guard let daemon = env["KTRLR_POKE_DAEMON"], let core = env["KTRLR_POKE_CORE"], let shots = env["POKE_SHOT_DIR"], env["POKE_LIFECYCLE"] != nil else {
            throw XCTSkip("needs a poke hub seeded by fixture/lifecycle-hub.sh: see the comment of LifecycleUITests")
        }
        continueAfterFailure = false
        let app = XCUIApplication()
        app.launchEnvironment = ["KTRLR_POKE_DAEMON": daemon, "KTRLR_POKE_CORE": core]
        app.launch()
        return (app, shots)
    }

    func testANewTerminalAndANewAgentStartFromTheBranch() throws {
        let (app, shots) = try launch()
        let row = app.buttons["session-lifecycle-parts"]
        app.waitUntilConnected()
        app.reach(row, "the seeded session is listed")
        row.tap()

        // An agent opens in the view the hub has set for it: claude in its terminal, the default, and pi as a chat.
        let starts = [("add-terminal", "terminal", "terminal", "terminal"), ("add-agent-claude", "claude", "terminal", "agent"), ("add-agent-pi", "pi", "chat-composer", "chat")]
        for (choice, name, lands, shot) in starts {
            app.openBranch()
            let parts = app.buttons.matching(NSPredicate(format: "identifier BEGINSWITH 'branch-part-'"))
            let before = parts.count
            app.buttons["session-add"].firstMatch.tap()
            let start = app.buttons[choice]
            XCTAssertTrue(start.waitForExistence(timeout: 60), "the sheet offers \(choice)")
            start.tap()
            app.waitUntilGone(start, "the sheet closes once it started")
            let title = app.branchTitle(name).waitForExistence(timeout: 60)
            let landed = (lands == "terminal" ? app.terminalView : app.descendants(matching: .any)[lands]).waitForExistence(timeout: 60)
            try save(app, shots, "lifecycle-added-\(shot).png")
            XCTAssertTrue(title && landed, "\(name) is on the screen in its \(lands)")
            if !app.descendants(matching: .any)["branch"].exists { app.openBranch() }
            try waitFor(app.descendants(matching: .any)["branch"], "exists == true", "the branch is open")
            XCTAssertEqual(parts.count, before + 1, "the branch lists it")
            try save(app, shots, "lifecycle-added-\(shot)-branch.png")
            app.closeBranch()
        }
    }

    func testStopStartAndRecycleWithItsRefusal() throws {
        let (app, shots) = try launch()
        let folder = app.buttons["session-lifecycle-folder"]
        let clean = app.buttons["session-lifecycle-clean"]
        let dirty = app.buttons["session-lifecycle-dirty"]
        app.waitUntilConnected()
        app.reach(folder, "the seeded sessions are listed")

        folder.swipeLeft()
        XCTAssertTrue(app.buttons["session-swipe-stop"].waitForExistence(timeout: 30), "the trailing swipe of a running session offers Stop")
        try save(app, shots, "lifecycle-swipe.png")
        app.buttons["session-swipe-stop"].firstMatch.tap()
        // iOS lists a dialog's button twice in the tree.
        let confirmStop = app.buttons["session-stop-confirm"].firstMatch
        XCTAssertTrue(confirmStop.waitForExistence(timeout: 30), "Stop asks before it ends anything")
        XCTAssertFalse(folder.label.contains("stopped"), "nothing stopped yet")
        try save(app, shots, "lifecycle-stop-confirm.png")
        confirmStop.tap()
        // A stopped session goes behind its repository's fold.
        let fold = app.buttons.matching(NSPredicate(format: "identifier BEGINSWITH 'stopped-'")).firstMatch
        app.reach(fold, "the stopped session has left the running ones")
        // The phone remembers a fold from an earlier run on this simulator.
        if fold.value as? String == "Folded" { fold.tap() }
        app.reach(folder, "the fold opens on it")
        try waitFor(folder, "label CONTAINS 'stopped'", "the row says stopped once the daemon's event arrives")

        folder.press(forDuration: 1.2)
        XCTAssertTrue(app.buttons["session-action-start"].waitForExistence(timeout: 30), "a stopped session offers Start")
        XCTAssertTrue(app.buttons["session-action-recycle"].exists && app.buttons["session-action-rename"].exists)
        XCTAssertFalse(app.buttons["session-action-stop"].exists, "and not Stop")
        try save(app, shots, "lifecycle-menu.png")
        app.buttons["session-action-rename"].firstMatch.tap()
        let field = app.textFields["rename-field"]
        XCTAssertTrue(field.waitForExistence(timeout: 30), "Rename turns the name into a field")
        let keyboard = app.keyboards.firstMatch
        XCTAssertTrue(keyboard.waitForExistence(timeout: 30), "with the keyboard up")
        field.typeText("dropped")
        app.descendants(matching: .any)["tree"].firstMatch.swipeUp()
        app.waitUntilGone(keyboard, "a swipe puts the keyboard away")
        app.reach(folder, "and the old name stays")
        XCTAssertFalse(field.exists)

        folder.press(forDuration: 1.2)
        app.buttons["session-action-rename"].firstMatch.tap()
        XCTAssertTrue(field.waitForExistence(timeout: 30) && keyboard.waitForExistence(timeout: 30))
        try save(app, shots, "lifecycle-rename.png")
        field.typeText("lifecycle-folder-2\n")
        let renamed = app.buttons["session-lifecycle-folder-2"]
        app.reach(renamed, "the row carries the new name")

        renamed.tap()
        let start = app.buttons["session-start"]
        XCTAssertTrue(start.waitForExistence(timeout: 30), "a stopped session's screen offers Start")
        try save(app, shots, "lifecycle-stopped.png")
        start.tap()
        XCTAssertTrue(app.terminalView.waitForExistence(timeout: 60), "the started session's terminal opens")
        app.goBack()

        app.reach(dirty, "the session with work at risk is listed")
        dirty.tap()
        try recycle(app)
        XCTAssertTrue(app.descendants(matching: .any)["recycle-refused"].waitForExistence(timeout: 60), "work at risk refuses the recycle")
        XCTAssertTrue(app.staticTexts["Changed files (2)"].exists && app.staticTexts["Unpushed commits (1)"].exists, "with what would be lost")
        XCTAssertFalse(app.buttons["recycle-confirm"].exists, "and no way to go on")
        try save(app, shots, "lifecycle-recycle-refused.png")
        app.buttons["recycle-close"].tap()
        app.goBack()
        XCTAssertTrue(dirty.waitForExistence(timeout: 30), "the refused session is still there")

        app.reach(clean, "the clean session is listed")
        clean.tap()
        try recycle(app)
        let confirm = app.buttons["recycle-confirm"].firstMatch
        XCTAssertTrue(confirm.waitForExistence(timeout: 60), "a clean checkout gets its Recycle button after the check")
        try save(app, shots, "lifecycle-recycle-confirm.png")
        confirm.tap()
        XCTAssertTrue(dirty.waitForExistence(timeout: 120), "the recycled session's screen closes back to the tree")
        try waitFor(clean, "exists == false", "and its row is gone")
        try save(app, shots, "lifecycle-after.png")
    }

    private func recycle(_ app: XCUIApplication) throws {
        let menu = app.buttons["session-actions"]
        XCTAssertTrue(menu.waitForExistence(timeout: 30), "the session screen has its actions menu")
        menu.tap()
        let item = app.buttons["session-action-recycle"].firstMatch
        XCTAssertTrue(item.waitForExistence(timeout: 30), "the menu lists Recycle")
        item.tap()
    }

    private func waitFor(_ element: XCUIElement, _ format: String, _ message: String) throws {
        let satisfied = expectation(for: NSPredicate(format: format), evaluatedWith: element)
        XCTAssertEqual(XCTWaiter().wait(for: [satisfied], timeout: 60), .completed, message)
    }

    private func save(_ app: XCUIApplication, _ directory: String, _ name: String) throws {
        try app.screenshot().pngRepresentation.write(to: URL(fileURLWithPath: directory).appendingPathComponent(name))
    }
}
