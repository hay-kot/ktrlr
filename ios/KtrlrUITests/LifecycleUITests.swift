import XCTest

/// A session's lifecycle against a scratch hub seeded by `fixture/lifecycle-hub.sh`: a long press on a row lists the actions, Stop
/// asks first, a stopped session starts from its own screen, a recycle of a checkout with work at risk is refused with the lists and
/// no way on, and a clean one recycles after its confirm. Needs TEST_RUNNER_KTRLR_POKE_DAEMON, _CORE, TEST_RUNNER_POKE_SHOT_DIR and
/// TEST_RUNNER_POKE_LIFECYCLE=1 (the hub is the seeded one); skipped without them. Every wait is on something the app shows, never on time.
final class LifecycleUITests: XCTestCase {
    func testStopStartAndRecycleWithItsRefusal() throws {
        let env = ProcessInfo.processInfo.environment
        guard let daemon = env["KTRLR_POKE_DAEMON"], let core = env["KTRLR_POKE_CORE"], let shots = env["POKE_SHOT_DIR"], env["POKE_LIFECYCLE"] != nil else {
            throw XCTSkip("needs a poke hub seeded by fixture/lifecycle-hub.sh: see the comment of LifecycleUITests")
        }
        continueAfterFailure = false
        let app = XCUIApplication()
        app.launchEnvironment = ["KTRLR_POKE_DAEMON": daemon, "KTRLR_POKE_CORE": core]
        app.launch()

        let folder = app.buttons["session-lifecycle-folder"]
        let clean = app.buttons["session-lifecycle-clean"]
        let dirty = app.buttons["session-lifecycle-dirty"]
        XCTAssertTrue(folder.waitForExistence(timeout: 60), "the seeded sessions are listed")
        app.waitUntilConnected()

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
        XCTAssertTrue(fold.waitForExistence(timeout: 60), "the stopped session has left the running ones")
        fold.tap()
        XCTAssertTrue(folder.waitForExistence(timeout: 30), "the fold opens on it")
        try waitFor(folder, "label CONTAINS 'stopped'", "the row says stopped once the daemon's event arrives")

        folder.press(forDuration: 1.2)
        XCTAssertTrue(app.buttons["session-action-start"].waitForExistence(timeout: 30), "a stopped session offers Start")
        XCTAssertTrue(app.buttons["session-action-recycle"].exists && app.buttons["session-action-rename"].exists)
        XCTAssertFalse(app.buttons["session-action-stop"].exists, "and not Stop")
        try save(app, shots, "lifecycle-menu.png")
        app.buttons["session-action-rename"].firstMatch.tap()
        // An alert drops the identifiers of what is in it, so the field is found by its place.
        let field = app.alerts["Rename session"].textFields.firstMatch
        if !field.waitForExistence(timeout: 30) { try save(app, shots, "lifecycle-rename-missing.png") }
        XCTAssertTrue(field.exists, "Rename opens with the name in a field")
        field.typeText("-2")
        try save(app, shots, "lifecycle-rename.png")
        app.alerts["Rename session"].buttons["Rename"].tap()
        let renamed = app.buttons["session-lifecycle-folder-2"]
        XCTAssertTrue(renamed.waitForExistence(timeout: 60), "the row carries the new name")

        renamed.tap()
        let start = app.buttons["session-start"]
        XCTAssertTrue(start.waitForExistence(timeout: 30), "a stopped session's screen offers Start")
        try save(app, shots, "lifecycle-stopped.png")
        start.tap()
        XCTAssertTrue(app.descendants(matching: .any)["terminal"].waitForExistence(timeout: 60), "the started session's terminal opens")
        app.goBack()

        XCTAssertTrue(dirty.waitForExistence(timeout: 30))
        dirty.tap()
        try recycle(app)
        XCTAssertTrue(app.descendants(matching: .any)["recycle-refused"].waitForExistence(timeout: 60), "work at risk refuses the recycle")
        XCTAssertTrue(app.staticTexts["Changed files (2)"].exists && app.staticTexts["Unpushed commits (1)"].exists, "with what would be lost")
        XCTAssertFalse(app.buttons["recycle-confirm"].exists, "and no way to go on")
        try save(app, shots, "lifecycle-recycle-refused.png")
        app.buttons["recycle-close"].tap()
        app.goBack()
        XCTAssertTrue(dirty.waitForExistence(timeout: 30), "the refused session is still there")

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
