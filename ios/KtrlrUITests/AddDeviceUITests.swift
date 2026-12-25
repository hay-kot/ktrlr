import XCTest

/// Add a device against examples/demo_hub (mise run ios-demo-hub, or a scratch copy of it). The app starts with no device and no poke
/// bridge. Needs TEST_RUNNER_ADD_DEVICE_HOST, _PORT, _USER, TEST_RUNNER_ADD_DEVICE_AUTHORIZED (the hub's authorized_keys file, which
/// the test appends the app's key to once the hub has refused it), TEST_RUNNER_ADD_DEVICE_FINGERPRINT (the host key the hub prints),
/// TEST_RUNNER_ADD_DEVICE_SESSION (the name of one session on the hub), TEST_RUNNER_ADD_DEVICE_OTHER_KEY (another host key, as
/// "type base64", for the changed-key run) and TEST_RUNNER_POKE_SHOT_DIR; skipped without them. Every wait is on something the
/// app shows, never on time.
final class AddDeviceUITests: XCTestCase {
    private struct Hub {
        let host: String
        let port: String
        let user: String
        let authorized: String
        let fingerprint: String
        let session: String
        let otherKey: String
        let shots: String
    }

    private func hub() throws -> Hub {
        let env = ProcessInfo.processInfo.environment
        guard let host = env["ADD_DEVICE_HOST"], let port = env["ADD_DEVICE_PORT"], let user = env["ADD_DEVICE_USER"],
            let authorized = env["ADD_DEVICE_AUTHORIZED"], let fingerprint = env["ADD_DEVICE_FINGERPRINT"],
            let session = env["ADD_DEVICE_SESSION"], let other = env["ADD_DEVICE_OTHER_KEY"], let shots = env["POKE_SHOT_DIR"]
        else {
            throw XCTSkip("needs a demo hub: see the comment of AddDeviceUITests")
        }
        return Hub(host: host, port: port, user: user, authorized: authorized, fingerprint: fingerprint, session: session, otherKey: other, shots: shots)
    }

    private func launch(_ extra: [String: String]) -> XCUIApplication {
        let app = XCUIApplication()
        app.launchEnvironment = ["KTRLR_RESET_DEVICES": "1"].merging(extra) { $1 }
        app.launch()
        return app
    }

    /// Adds the demo hub the way a person does: trust the host key, add the app's key to the hub, connect. Ends on the tree.
    private func addTheDemoHub(_ hub: Hub) throws -> XCUIApplication {
        let app = launch([:])

        // First launch: nothing to show yet, and a way to start.
        let start = app.buttons["empty-add-device"]
        XCTAssertTrue(start.waitForExistence(timeout: 60), "the empty state offers Add a device")
        try save(app, hub.shots, "first-launch.png")
        start.tap()

        // The sheet opens on the ways in. Without a camera, as on the simulator, Scan is not offered.
        let byHand = app.buttons["add-device-by-hand"]
        XCTAssertTrue(byHand.waitForExistence(timeout: 30), "the sheet offers the ways to name the hub")
        XCTAssertTrue(app.descendants(matching: .any)["add-device-paste"].exists, "pasting the link is one of them")
        try save(app, hub.shots, "add-device-ways.png")
        byHand.tap()

        let host = app.textFields["add-device-host"]
        XCTAssertTrue(host.waitForExistence(timeout: 30), "the form takes the sheet's place")
        try type("Demo hub", into: app.textFields["add-device-name"])
        try type(hub.host, into: host)
        try replace(in: app.textFields["add-device-port"], with: hub.port)
        try type(hub.user, into: app.textFields["add-device-user"])
        app.keyboards.buttons["Done"].tap()
        try save(app, hub.shots, "add-device.png")

        connect(app)
        // First use of the host key: the same sheet asks, with the fingerprint the hub printed.
        let fingerprint = app.staticTexts["trust-fingerprint"]
        XCTAssertTrue(fingerprint.waitForExistence(timeout: 60), "the sheet asks whether to trust the hub")
        XCTAssertEqual(fingerprint.label, hub.fingerprint)
        XCTAssertTrue(app.descendants(matching: .any)["kex-chip"].exists, "with the key exchange chip")
        try save(app, hub.shots, "trust-sheet.png")
        app.buttons["trust-confirm"].tap()

        // A hub that does not know the key yet refuses it: the sheet shows the key with the command that adds it. A hub that has the key
        // from an earlier run (the app's key is kept across launches) lets the device in at once.
        let status = app.descendants(matching: .any)["add-device-status"]
        let sessions = app.buttons["session-\(hub.session)"]
        var refused = false
        for _ in 0..<18 where !sessions.exists && !refused {
            refused = status.waitForExistence(timeout: 5)
        }
        if refused {
            XCTAssertTrue(status.label.contains("does not know this iPhone yet"), status.label)
            XCTAssertTrue(app.staticTexts["device-key-command"].label.contains(">> ~/.ssh/authorized_keys"), "the command that adds the key")
            XCTAssertTrue(app.buttons["copy-command"].exists)
            try save(app, hub.shots, "copy-key.png")
            let keyLine = app.staticTexts["device-key-line"]
            XCTAssertTrue(scrollTo(keyLine, in: app), "the key alone is under the command")
            XCTAssertTrue(keyLine.label.hasPrefix("ecdsa-sha2-nistp256 AAAA"), keyLine.label)
            let line = keyLine.label
            _ = scrollTo(app.buttons["copy-key"], in: app)
            app.buttons["copy-key"].tap()
            XCTAssertTrue(app.buttons["copy-key"].label.contains("Copied"), "Copy key says it copied")

            // The person adds the key on the hub (here: the test appends it to the demo hub's file).
            let handle = try FileHandle(forWritingTo: URL(fileURLWithPath: hub.authorized))
            try handle.seekToEnd()
            try handle.write(contentsOf: Data((line + "\n").utf8))
            try handle.close()

            connect(app)
        }
        XCTAssertTrue(sessions.waitForExistence(timeout: 90), "the demo sessions show in the tree")
        XCTAssertTrue(app.buttons["sidebar"].exists, "the tree is the home screen")
        try save(app, hub.shots, "add-device-sessions.png")

        return app
    }

    func testAddTheDemoHubTrustItAndLandOnItsSessions() throws {
        let hub = try hub()
        continueAfterFailure = false
        let app = try addTheDemoHub(hub)

        app.openSettings()
        let state = app.staticTexts["device-link-state"]
        XCTAssertTrue(state.waitForExistence(timeout: 30), "the device row shows")
        try waitFor(state, "label == 'Connected'", "the link is up")
        XCTAssertTrue(app.descendants(matching: .any)["kex-chip"].exists, "the key exchange chip shows")
        try save(app, hub.shots, "settings-devices.png")
        XCTAssertTrue(app.buttons["settings-remove-device"].exists)
        XCTAssertTrue(app.buttons["settings-copy-key"].exists || app.staticTexts["Copy key again"].exists)
    }

    /// Opens the demo hub's terminal over ssh (the third exec channel, `ktrl core stdio`) and types into it.
    /// Needs TEST_RUNNER_ADD_DEVICE_TERMINAL too: the name of the terminal the hub lists.
    func testOpenTheDemoHubsTerminalOverSshAndTypeIntoIt() throws {
        let hub = try hub()
        guard let name = ProcessInfo.processInfo.environment["ADD_DEVICE_TERMINAL"] else { throw XCTSkip("needs TEST_RUNNER_ADD_DEVICE_TERMINAL") }
        continueAfterFailure = false
        let app = try addTheDemoHub(hub)

        let row = app.buttons["terminal-\(name)"]
        var swipes = 0
        while !row.waitForExistence(timeout: 5) && swipes < 12 {
            app.swipeUp()
            swipes += 1
        }
        XCTAssertTrue(row.exists, "the hub's terminal is listed, and not faded")
        XCTAssertTrue(row.isEnabled)
        row.tap()

        app.waitForBranchTitle(name)
        let terminal = app.terminalView
        try waitForText("pick one", in: terminal)
        terminal.tap()
        let two = app.buttons["key-2"]
        XCTAssertTrue(two.waitForExistence(timeout: 30), "the key row shows with the keyboard")
        two.tap()
        try waitForText("you picked 2", in: terminal)
        try save(app, hub.shots, "ssh-terminal.png")
    }

    /// Opens the demo hub's pairing link as the Camera app would. Needs TEST_RUNNER_ADD_DEVICE_PAIR_LINK too: the link the hub prints.
    func testAPairingLinkShowsItsHostKeyToTrustAndConnectsWithItPinned() throws {
        let hub = try hub()
        guard let link = ProcessInfo.processInfo.environment["ADD_DEVICE_PAIR_LINK"], let url = URL(string: link) else { throw XCTSkip("needs TEST_RUNNER_ADD_DEVICE_PAIR_LINK") }
        continueAfterFailure = false
        let app = launch([:])
        XCTAssertTrue(app.buttons["empty-add-device"].waitForExistence(timeout: 60), "the app is up with no device")
        app.open(url)

        // The code names the host key, so the sheet shows it before anything is dialled and says where it is from.
        let fingerprint = app.staticTexts["trust-fingerprint"]
        XCTAssertTrue(fingerprint.waitForExistence(timeout: 30), "the link opens Add a device on the hub's key")
        XCTAssertEqual(fingerprint.label, hub.fingerprint)
        let note = app.staticTexts["trust-from-code"]
        XCTAssertTrue(note.exists && note.label.contains("a link that opened Ktrlr"), "it says where the key is from: \(note.label)")
        try save(app, hub.shots, "pairing-host-key.png")
        app.buttons["trust-confirm"].tap()

        let status = app.descendants(matching: .any)["add-device-status"]
        let sessions = app.buttons["session-\(hub.session)"]
        var refused = false
        for _ in 0..<18 where !sessions.exists && !refused {
            refused = status.waitForExistence(timeout: 5)
        }
        try save(app, hub.shots, "pairing-after-connect.png")
        if refused {
            let keyLine = app.staticTexts["device-key-line"]
            XCTAssertTrue(scrollTo(keyLine, in: app), "the key alone is under the command")
            let handle = try FileHandle(forWritingTo: URL(fileURLWithPath: hub.authorized))
            try handle.seekToEnd()
            try handle.write(contentsOf: Data((keyLine.label + "\n").utf8))
            try handle.close()
            connect(app)
        }
        XCTAssertTrue(sessions.waitForExistence(timeout: 90), "the demo sessions show in the tree")
        try save(app, hub.shots, "pairing-sessions.png")
    }

    /// Needs TEST_RUNNER_ADD_DEVICE_PAIR_LINK too.
    func testAPairingLinkOpensOverTheConnectionError() throws {
        let hub = try hub()
        guard let link = ProcessInfo.processInfo.environment["ADD_DEVICE_PAIR_LINK"], let url = URL(string: link) else { throw XCTSkip("needs TEST_RUNNER_ADD_DEVICE_PAIR_LINK") }
        continueAfterFailure = false
        // Nothing listens on port 1, so the hub cannot be reached.
        let device = """
            [{"id": "6B29FC40-CA47-4067-8C9F-9E7D4D0A1B02", "name": "Old hub", "host": "\(hub.host)", "port": 1, "user": "\(hub.user)", "pinnedHostKey": "\(hub.otherKey)"}]
            """
        let app = launch(["KTRLR_SEED_DEVICES": device])
        let strip = app.buttons["connection-strip"]
        XCTAssertTrue(strip.waitForExistence(timeout: 60), "the strip says that the hub cannot be reached")
        try waitFor(strip, "isEnabled == true", "the strip has an error to show")
        strip.tap()
        XCTAssertTrue(app.staticTexts["connection-error"].waitForExistence(timeout: 30), "a tap shows the error")

        app.open(url)
        let fingerprint = app.staticTexts["trust-fingerprint"]
        XCTAssertTrue(fingerprint.waitForExistence(timeout: 30), "the link opens Add a device, not the error that was open")
        XCTAssertEqual(fingerprint.label, hub.fingerprint)
        try save(app, hub.shots, "pairing-over-error.png")
    }

    func testAChangedHostKeyBlocksWithNoWayToTrustIt() throws {
        let hub = try hub()
        continueAfterFailure = false
        let device = """
            [{"id": "6B29FC40-CA47-4067-8C9F-9E7D4D0A1B01", "name": "Demo hub", "host": "\(hub.host)", "port": \(hub.port), "user": "\(hub.user)", "pinnedHostKey": "\(hub.otherKey)"}]
            """
        let app = launch(["KTRLR_SEED_DEVICES": device])

        let offered = app.staticTexts["changed-offered"]
        XCTAssertTrue(offered.waitForExistence(timeout: 60), "the changed-key sheet shows")
        XCTAssertEqual(offered.label, hub.fingerprint, "it names the key the hub offers")
        XCTAssertTrue(app.staticTexts["changed-pinned"].label.hasPrefix("SHA256:"), "and the key that was trusted")
        XCTAssertTrue(app.buttons["changed-remove"].exists)
        XCTAssertTrue(app.buttons["changed-cancel"].exists)
        XCTAssertEqual(app.buttons.matching(NSPredicate(format: "label CONTAINS[c] 'trust' OR label CONTAINS[c] 'anyway'")).count, 0, "no way to trust the new key")
        try save(app, hub.shots, "changed-key.png")

        // Cancel closes the sheet and leaves the device offline, with the reason on its row.
        app.buttons["changed-cancel"].tap()
        app.openSettings()
        XCTAssertTrue(app.staticTexts["device-link-state"].waitForExistence(timeout: 30))
        XCTAssertEqual(app.staticTexts["device-link-state"].label, "Host key changed")
        app.buttons["settings-remove-device"].tap()
        app.buttons.matching(identifier: "settings-remove-confirm").firstMatch.tap()
        XCTAssertTrue(app.buttons["settings-add-device"].waitForExistence(timeout: 30), "removing the device leaves Add a device")
    }

    // MARK: Helpers

    private func connect(_ app: XCUIApplication) {
        app.buttons["add-device-connect"].tap()
    }

    private func type(_ text: String, into field: XCUIElement) throws {
        XCTAssertTrue(field.waitForExistence(timeout: 10), "the field is there")
        field.tap()
        field.typeText(text)
    }

    private func replace(in field: XCUIElement, with text: String) throws {
        // The text sits at the field's trailing edge, so a tap there puts the cursor after it, for the deletes to take it away.
        field.coordinate(withNormalizedOffset: CGVector(dx: 0.99, dy: 0.5)).tap()
        let old = field.value as? String ?? ""
        field.typeText(String(repeating: XCUIKeyboardKey.delete.rawValue, count: old.count) + text)
        XCTAssertEqual(field.value as? String, text, "the new text takes the old one's place")
    }

    /// Scrolls the sheet until the element is on screen; its content is a List, which draws lazily.
    private func scrollTo(_ element: XCUIElement, in app: XCUIApplication) -> Bool {
        var swipes = 0
        while !(element.exists && element.isHittable) && swipes < 8 {
            app.swipeUp()
            swipes += 1
        }
        return element.exists
    }

    private func waitFor(_ element: XCUIElement, _ predicate: String, _ message: String) throws {
        let expectation = expectation(for: NSPredicate(format: predicate), evaluatedWith: element)
        XCTAssertEqual(XCTWaiter().wait(for: [expectation], timeout: 60), .completed, message)
    }

    /// The terminal's visible text is its accessibility value; the wait ends when it holds the text.
    private func waitForText(_ text: String, in terminal: XCUIElement) throws {
        let holdsText = expectation(for: NSPredicate(format: "value CONTAINS %@", text), evaluatedWith: terminal)
        XCTAssertEqual(XCTWaiter().wait(for: [holdsText], timeout: 60), .completed, "the terminal shows \(text)")
    }

    private func save(_ app: XCUIApplication, _ directory: String, _ name: String) throws {
        try app.screenshot().pngRepresentation.write(to: URL(fileURLWithPath: directory).appendingPathComponent(name))
    }
}
