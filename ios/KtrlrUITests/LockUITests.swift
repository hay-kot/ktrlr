import XCTest

/// The app lock with the stub authenticator (`KTRLR_LOCK=stub`): the simulator cannot be driven through Face ID, so Unlock succeeds
/// when tapped. The policy has unit tests; this checks what the person sees. Needs no hub. TEST_RUNNER_POKE_SHOT_DIR, when set,
/// receives screenshots.
final class LockUITests: XCTestCase {
    /// The lock protects a saved hub, so the app starts with one that nothing answers for.
    private static let savedHub = #"[{"id":"8B0C2C0E-52B1-4E0C-9C39-6D1C7C1D7A11","name":"Studio","user":"demo","host":"studio.invalid"}]"#

    private func launch(_ lock: String = "stub", hub: Bool = true) -> XCUIApplication {
        let app = XCUIApplication()
        app.launchEnvironment = ["KTRLR_LOCK": lock, "KTRLR_RESET_DEVICES": "1"]
        if hub { app.launchEnvironment["KTRLR_SEED_DEVICES"] = Self.savedHub }
        app.launch()
        return app
    }

    private func shot(_ app: XCUIApplication, _ name: String) throws {
        guard let directory = ProcessInfo.processInfo.environment["POKE_SHOT_DIR"] else { return }
        try app.screenshot().pngRepresentation.write(to: URL(fileURLWithPath: directory).appendingPathComponent(name))
    }

    private func setLockAfter(_ app: XCUIApplication, _ title: String) {
        app.openSettings()
        let picker = lockAfterRow(app)
        picker.tap()
        app.buttons[title].tap()
        app.buttons["page-back"].tap()
        XCTAssertTrue(picker.waitForExistence(timeout: 10))
        XCTAssertTrue(picker.label.contains(title), "the picker shows \(title): \(picker.label)")
        app.closeSettings()
    }

    /// Settings is longer than the screen, and its list makes only the rows in sight.
    private func lockAfterRow(_ app: XCUIApplication) -> XCUIElement {
        let row = app.buttons["settings-lock-after"]
        for _ in 0..<4 where !(row.exists && row.isHittable) { app.swipeUp() }
        XCTAssertTrue(row.waitForExistence(timeout: 10), "Settings has the Lock after row")
        return row
    }

    private func unlock(_ app: XCUIApplication) {
        let button = app.buttons["lock-unlock"]
        XCTAssertTrue(button.waitForExistence(timeout: 30), "the cover has an Unlock button")
        button.tap()
        XCTAssertTrue(app.buttons["sidebar"].waitForExistence(timeout: 10), "the app shows after Unlock")
        XCTAssertFalse(app.otherElements["lock-cover"].exists, "the cover is gone")
    }

    func testTheCoverShowsOnLaunchAndUnlockOpensTheApp() throws {
        continueAfterFailure = false
        let app = launch()
        XCTAssertTrue(app.otherElements["lock-cover"].waitForExistence(timeout: 30), "the cover shows on launch")
        XCTAssertTrue(app.staticTexts["Ktrlr is locked"].exists)
        try shot(app, "lock-cover.png")
        unlock(app)
        app.terminate()
    }

    /// `stub-fail` stands for a phone with no passcode, which can never unlock.
    func testTheFirstRunOpensOnAPhoneThatCannotUnlock() throws {
        continueAfterFailure = false
        let app = launch("stub-fail", hub: false)
        XCTAssertTrue(app.buttons["empty-add-device"].waitForExistence(timeout: 30))
        XCTAssertTrue(app.buttons["empty-add-device"].isHittable, "nothing covers the first run")
        XCTAssertFalse(app.otherElements["lock-cover"].exists)
        XCTAssertTrue(app.descendants(matching: .any)["empty-get-ktrlr"].isHittable)
        try shot(app, "first-run.png")
        XCUIDevice.shared.press(.home)
        XCTAssertTrue(app.wait(for: .runningBackground, timeout: 10))
        app.activate()
        XCTAssertTrue(app.buttons["empty-add-device"].waitForExistence(timeout: 10))
        XCTAssertFalse(app.otherElements["lock-cover"].exists, "still none after the background")
        app.terminate()
    }

    func testAFailedUnlockKeepsTheCoverAndSaysSo() throws {
        continueAfterFailure = false
        let app = launch("stub-fail")
        let button = app.buttons["lock-unlock"]
        XCTAssertTrue(button.waitForExistence(timeout: 30))
        button.tap()
        XCTAssertTrue(app.staticTexts["lock-failure"].waitForExistence(timeout: 10), "the cover says why")
        XCTAssertFalse(app.buttons["sidebar"].isHittable, "the app stays under the cover")
        app.terminate()
    }

    /// The app switcher shows the app's last snapshot. Opening it is a springboard gesture, so this only saves the picture for a person to look at.
    func testTheAppSwitcherSnapshotIsTheCover() throws {
        guard ProcessInfo.processInfo.environment["POKE_SHOT_DIR"] != nil else { throw XCTSkip("saves a screenshot only: needs TEST_RUNNER_POKE_SHOT_DIR") }
        continueAfterFailure = false
        let app = launch()
        unlock(app)
        XCUIDevice.shared.press(.home)
        XCTAssertTrue(app.wait(for: .runningBackground, timeout: 10))
        let springboard = XCUIApplication(bundleIdentifier: "com.apple.springboard")
        let bottom = springboard.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.99))
        let middle = springboard.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.5))
        bottom.press(forDuration: 0.1, thenDragTo: middle, withVelocity: .slow, thenHoldForDuration: 1)
        let directory = ProcessInfo.processInfo.environment["POKE_SHOT_DIR"] ?? ""
        try XCUIScreen.main.screenshot().pngRepresentation.write(to: URL(fileURLWithPath: directory).appendingPathComponent("lock-switcher.png"))
        app.terminate()
    }

    func testTheCoverReturnsAfterTheBackgroundForTheChosenTimeAndTheSettingIsKept() throws {
        continueAfterFailure = false
        var app = launch()
        unlock(app)
        setLockAfter(app, "5 minutes")
        try shot(app, "lock-settings.png")
        app.terminate()

        app = launch()
        unlock(app)
        app.openSettings()
        XCTAssertTrue(lockAfterRow(app).label.contains("5 minutes"), "the setting survived a relaunch")
        app.closeSettings()

        // Inside the 5 minutes the app comes back unlocked.
        XCUIDevice.shared.press(.home)
        XCTAssertTrue(app.wait(for: .runningBackground, timeout: 10))
        app.activate()
        XCTAssertTrue(app.buttons["sidebar"].waitForExistence(timeout: 10))
        XCTAssertFalse(app.otherElements["lock-cover"].exists, "a short trip does not lock")

        // Immediately: any trip locks, and the cover shows before Unlock.
        setLockAfter(app, "Immediately")
        XCUIDevice.shared.press(.home)
        XCTAssertTrue(app.wait(for: .runningBackground, timeout: 10))
        app.activate()
        XCTAssertTrue(app.otherElements["lock-cover"].waitForExistence(timeout: 10), "the cover shows after the app was in the background")
        XCTAssertFalse(app.buttons["sidebar"].isHittable, "nothing under the cover can be tapped")
        unlock(app)

        setLockAfter(app, "1 minute")
        app.terminate()
    }
}
