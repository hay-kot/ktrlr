import XCTest

/// A device with two routes against two demo hubs (examples/demo_hub) that share one host key, with the network set by the debug
/// launch hooks, since the simulator has no Wi-Fi. Needs TEST_RUNNER_ROUTES_HOST, _PORT_HOME (the hub behind the first route),
/// _PORT_AWAY (the second), _USER, _HOST_KEY (the shared host key as "type base64"), _CLOSED_PORT (a port nothing listens on) and
/// TEST_RUNNER_POKE_SHOT_DIR; skipped without them. Both hubs must already know the app's key (run AddDeviceUITests against one,
/// and append its line to the other's authorized_keys). Every wait is on something the app shows.
final class RoutesUITests: XCTestCase {
    private struct Setup {
        let host: String
        let home: String
        let away: String
        let closed: String
        let user: String
        let hostKey: String
        let shots: String
    }

    private func setup() throws -> Setup {
        let env = ProcessInfo.processInfo.environment
        guard let host = env["ROUTES_HOST"], let home = env["ROUTES_PORT_HOME"], let away = env["ROUTES_PORT_AWAY"], let closed = env["ROUTES_CLOSED_PORT"],
            let user = env["ROUTES_USER"], let key = env["ROUTES_HOST_KEY"], let shots = env["POKE_SHOT_DIR"]
        else {
            throw XCTSkip("needs two demo hubs: see the comment of RoutesUITests")
        }
        return Setup(host: host, home: home, away: away, closed: closed, user: user, hostKey: key, shots: shots)
    }

    /// A saved device as the app's devices file holds it: the first route on the Wi-Fi named HomeNet, the second on any other network.
    private func device(_ setup: Setup, firstPort: String) -> String {
        """
        [{"id":"8D3C5C9A-6A0E-4B1B-9E43-0F2D6D0F3B11","name":"Demo hub","user":"\(setup.user)","pinnedHostKey":"\(setup.hostKey)","routes":[
        {"id":"1D3C5C9A-6A0E-4B1B-9E43-0F2D6D0F3B11","name":"Home Wi-Fi","host":"\(setup.host)","port":\(firstPort),"rule":{"onWifi":{"_0":["HomeNet"]}}},
        {"id":"2D3C5C9A-6A0E-4B1B-9E43-0F2D6D0F3B11","name":"Tailscale","host":"\(setup.host)","port":\(setup.away),"rule":{"anyOtherNetwork":{}}}]}]
        """
    }

    private func launch(_ devices: String, network: [String: String]) -> XCUIApplication {
        let app = XCUIApplication()
        app.launchEnvironment = ["KTRLR_SEED_DEVICES": devices].merging(network) { $1 }
        app.launch()
        return app
    }

    private func capsule(_ app: XCUIApplication) -> XCUIElement {
        app.descendants(matching: .any)["link-capsule"]
    }

    private func waitForLabel(_ element: XCUIElement, _ label: String) {
        XCTAssertTrue(element.waitForExistence(timeout: 60), "the link capsule shows")
        let expectation = expectation(for: NSPredicate(format: "label == %@", label), evaluatedWith: element)
        XCTAssertEqual(XCTWaiter().wait(for: [expectation], timeout: 90), .completed, "the capsule says '\(label)', not '\(element.label)'")
    }

    func testTheRouteFollowsTheNetworkAndTheLabelSaysWhich() throws {
        let s = try setup()
        continueAfterFailure = false
        let devices = device(s, firstPort: s.home)

        let home = launch(devices, network: ["KTRLR_DEBUG_SSID": "HomeNet"])
        waitForLabel(capsule(home), "Connected via Home Wi-Fi")
        try save(home, s.shots, "route-home.png")

        home.tabBars.buttons["Settings"].tap()
        let via = home.staticTexts["device-route-in-use"]
        XCTAssertTrue(via.waitForExistence(timeout: 30), "Settings names the route in use")
        XCTAssertTrue(via.label.contains("Home Wi-Fi"), via.label)
        home.buttons["settings-routes"].tap()
        XCTAssertTrue(home.buttons["route-Tailscale"].waitForExistence(timeout: 10), "the routes list shows both routes")
        XCTAssertTrue(home.buttons["route-Home Wi-Fi"].exists)
        try save(home, s.shots, "routes-settings.png")
        home.terminate()

        let away = launch(devices, network: ["KTRLR_DEBUG_SSID": "Cafe"])
        waitForLabel(capsule(away), "Connected via Tailscale")
        try save(away, s.shots, "route-away.png")
        away.terminate()
    }

    func testAnAddressThatDoesNotAnswerFallsToTheNextWhenTheNetworkNameIsUnknown() throws {
        let s = try setup()
        continueAfterFailure = false
        // The phone is on Wi-Fi but cannot read its name (no entitlement), so both routes may fit and the first, a closed port, is skipped.
        let app = launch(device(s, firstPort: s.closed), network: ["KTRLR_DEBUG_NETWORK": "wifi"])
        waitForLabel(capsule(app), "Connected via Tailscale")
        app.terminate()
    }

    func testARouteThatDoesNotMatchIsNotUsedOnCellular() throws {
        let s = try setup()
        continueAfterFailure = false
        let app = launch(device(s, firstPort: s.home), network: ["KTRLR_DEBUG_NETWORK": "cellular"])
        waitForLabel(capsule(app), "Connected via Tailscale")
        app.terminate()
    }

    func testARouteIsAddedFromSettings() throws {
        let s = try setup()
        continueAfterFailure = false
        let app = launch(device(s, firstPort: s.home), network: ["KTRLR_DEBUG_SSID": "HomeNet"])
        waitForLabel(capsule(app), "Connected via Home Wi-Fi")
        app.tabBars.buttons["Settings"].tap()
        app.buttons["settings-routes"].tap()
        app.buttons["routes-add"].tap()

        let host = app.textFields["route-host"]
        XCTAssertTrue(host.waitForExistence(timeout: 10), "the route form opens")
        XCTAssertFalse(app.buttons["route-save"].isEnabled, "no host yet")
        app.textFields["route-name"].tap()
        app.textFields["route-name"].typeText("Spare")
        host.tap()
        host.typeText(s.host)
        app.buttons["route-save"].tap()
        XCTAssertTrue(app.buttons["route-Spare"].waitForExistence(timeout: 10), "the new route is listed")
        app.terminate()
    }

    private func save(_ app: XCUIApplication, _ directory: String, _ name: String) throws {
        try app.screenshot().pngRepresentation.write(to: URL(fileURLWithPath: directory).appendingPathComponent(name))
    }
}
