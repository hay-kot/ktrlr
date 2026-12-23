import XCTest

/// Notifications end to end against a scratch `demo_hub` whose `push.relay` is a fake relay on loopback, on a Simulator where the
/// app is not installed yet (the permission must not have been asked, and the saved device must survive a cold start). Needs
/// TEST_RUNNER_PUSH_HOST, _PORT, _USER, TEST_RUNNER_PUSH_AUTHORIZED (the hub's authorized_keys file), TEST_RUNNER_PUSH_SESSION (the
/// session with a question) and TEST_RUNNER_PUSH_DIR, where it saves screenshots and writes `ready` once the app is closed. Whoever
/// runs it then raises a question on the hub and hands the note the relay got to `xcrun simctl push`. Skipped without them.
final class PushUITests: XCTestCase {
    private var springboard: XCUIApplication { XCUIApplication(bundleIdentifier: "com.apple.springboard") }

    @MainActor
    func testTurnOnNotificationsAndOpenTheSessionFromATapOnAClosedApp() throws {
        let env = ProcessInfo.processInfo.environment
        guard let host = env["PUSH_HOST"], let port = env["PUSH_PORT"], let user = env["PUSH_USER"], let authorized = env["PUSH_AUTHORIZED"],
            let session = env["PUSH_SESSION"], let folder = env["PUSH_DIR"]
        else { throw XCTSkip("needs a demo hub with a fake push relay: see the comment of PushUITests") }
        continueAfterFailure = false
        let app = XCUIApplication()
        app.launch()
        try add(app, host: host, port: port, user: user, authorized: authorized, session: session)

        let waiting = app.buttons["waiting"]
        XCTAssertTrue(waiting.waitForExistence(timeout: 60), "a question waits")
        app.openSidebar()
        app.buttons.matching(NSPredicate(format: "identifier == 'sidebar-needs-you'")).firstMatch.tap()
        let turnOn = app.buttons["push-offer-turn-on"]
        XCTAssertTrue(turnOn.waitForExistence(timeout: 60), "Needs you offers notifications")
        try save(folder, "needs-you-offer")
        turnOn.tap()

        let allow = springboard.alerts.buttons["Allow"]
        XCTAssertTrue(allow.waitForExistence(timeout: 30), "iOS asks")
        try save(folder, "system-prompt")
        allow.tap()
        app.waitUntilGone(turnOn, "the offer goes once it is answered")

        app.buttons["page-back"].tap()
        app.openSettings()
        let state = app.staticTexts["push-state"]
        XCTAssertTrue(state.waitForExistence(timeout: 30), "Settings says how notifications stand")
        let settled = XCTNSPredicateExpectation(predicate: NSPredicate(format: "label CONTAINS 'tells this iPhone' OR label == 'Not set up.'"), object: state)
        XCTAssertEqual(XCTWaiter().wait(for: [settled], timeout: 60), .completed, state.label)
        try save(folder, "settings-notifications")
        XCTAssertTrue(state.label.contains("tells this iPhone"), "registered with the hub")

        app.terminate()
        try Data().write(to: URL(fileURLWithPath: folder).appendingPathComponent("ready"))
        let banner = springboard.descendants(matching: .any).matching(NSPredicate(format: "label CONTAINS 'An agent needs you'")).firstMatch
        XCTAssertTrue(banner.waitForExistence(timeout: 120), "the note shows with the app closed")
        let drawn = XCTNSPredicateExpectation(predicate: NSPredicate(format: "isHittable == true"), object: banner)
        XCTAssertEqual(XCTWaiter().wait(for: [drawn], timeout: 30), .completed, "the banner is on screen")
        try save(folder, "notification")
        banner.tap()

        app.waitForBranchTitle(session, timeout: 90)
        try save(folder, "tapped-session")
    }

    private func add(_ app: XCUIApplication, host: String, port: String, user: String, authorized: String, session: String) throws {
        let start = app.buttons["empty-add-device"]
        XCTAssertTrue(start.waitForExistence(timeout: 60), "a fresh install")
        start.tap()
        app.buttons["add-device-by-hand"].tap()
        let hostField = app.textFields["add-device-host"]
        XCTAssertTrue(hostField.waitForExistence(timeout: 30))
        for (field, text) in [(app.textFields["add-device-name"], "Demo hub"), (hostField, host), (app.textFields["add-device-user"], user)] {
            field.tap()
            field.typeText(text)
        }
        let portField = app.textFields["add-device-port"]
        portField.tap()
        portField.coordinate(withNormalizedOffset: CGVector(dx: 0.97, dy: 0.5)).doubleTap()
        portField.typeText(port)
        // A Simulator with its hardware keyboard connected shows no keyboard to dismiss.
        if app.keyboards.buttons["Done"].exists { app.keyboards.buttons["Done"].tap() }
        app.buttons["add-device-connect"].tap()
        let trust = app.buttons["trust-confirm"]
        XCTAssertTrue(trust.waitForExistence(timeout: 60))
        trust.tap()

        // The app's key outlives an uninstall in the Simulator's Keychain only sometimes, so the hub may or may not know it.
        let sessions = app.buttons["session-\(session)"]
        let keyLine = app.staticTexts["device-key-line"]
        let status = app.descendants(matching: .any)["add-device-status"]
        var refused = false
        for _ in 0..<18 where !sessions.exists && !refused {
            refused = status.waitForExistence(timeout: 5)
        }
        if refused {
            var swipes = 0
            while !(keyLine.exists && keyLine.isHittable) && swipes < 8 {
                app.swipeUp()
                swipes += 1
            }
            let file = try FileHandle(forWritingTo: URL(fileURLWithPath: authorized))
            try file.seekToEnd()
            try file.write(contentsOf: Data((keyLine.label + "\n").utf8))
            try file.close()
            app.buttons["add-device-connect"].tap()
        }
        XCTAssertTrue(sessions.waitForExistence(timeout: 90), "the hub's sessions show")
    }

    private func save(_ folder: String, _ name: String) throws {
        try XCUIScreen.main.screenshot().pngRepresentation.write(to: URL(fileURLWithPath: folder).appendingPathComponent("\(name).png"))
    }
}
