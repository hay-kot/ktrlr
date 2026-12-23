import XCTest

/// The menus that act on a session, a part or a loose terminal draw their rows in the menu's own colour, in dark and light: no accent and
/// no red. Needs the hub of LifecycleUITests with one plain terminal besides (`HC_SESSION=<scratch> hc run --bg bash`), its variables and
/// TEST_RUNNER_POKE_ACTION_MENUS=1; skipped without them.
final class ActionMenuUITests: XCTestCase {
    func testTheMenusHaveNoColourInDark() throws { try walk(mode: "dark") }
    func testTheMenusHaveNoColourInLight() throws { try walk(mode: "light") }

    private func walk(mode: String) throws {
        let env = ProcessInfo.processInfo.environment
        guard let daemon = env["KTRLR_POKE_DAEMON"], let core = env["KTRLR_POKE_CORE"], let shots = env["POKE_SHOT_DIR"], env["POKE_ACTION_MENUS"] != nil else {
            throw XCTSkip("needs a poke hub seeded by fixture/lifecycle-hub.sh: see the comment of ActionMenuUITests")
        }
        continueAfterFailure = false
        let app = XCUIApplication()
        app.launchEnvironment = ["KTRLR_POKE_DAEMON": daemon, "KTRLR_POKE_CORE": core]
        app.launchArguments = ["-appearance.mode", mode]
        app.launch()
        app.waitUntilConnected()

        let session = app.buttons["session-lifecycle-parts"]
        app.reach(session, "the seeded session is listed")
        session.press(forDuration: 1.2)
        try check(app, ["session-add", "session-action-stop", "session-action-recycle", "session-action-rename"], shots, "menu-session-\(mode).png")

        let loose = app.buttons.matching(NSPredicate(format: "identifier BEGINSWITH 'terminal-'")).firstMatch
        app.reach(loose, "the plain terminal is listed")
        loose.press(forDuration: 1.2)
        try check(app, ["part-action-copy", "part-action-close"], shots, "menu-loose-\(mode).png")
        loose.tap()
        app.buttons["terminal-actions"].firstMatch.tap()
        try check(app, ["part-action-copy", "part-action-close"], shots, "menu-loose-header-\(mode).png")
        app.goBack()

        app.reach(session, "the seeded session is listed")
        session.tap()
        app.buttons["session-actions"].firstMatch.tap()
        try check(app, ["part-action-copy", "part-action-close", "session-add", "session-action-stop", "session-action-recycle"], shots, "menu-header-\(mode).png")
        app.openBranch()
        app.buttons.matching(NSPredicate(format: "identifier BEGINSWITH 'branch-part-'")).firstMatch.press(forDuration: 1.2)
        try check(app, ["part-action-copy", "part-action-close"], shots, "menu-branch-part-\(mode).png")
    }

    /// Saves the open menu, checks that no pixel of its rows has a hue, and closes it with a tap between the menu and the key bar.
    private func check(_ app: XCUIApplication, _ rows: [String], _ shots: String, _ name: String) throws {
        let first = app.buttons[rows[0]].firstMatch
        XCTAssertTrue(first.waitForExistence(timeout: 30), "\(name): the menu opens")
        let shot = app.screenshot()
        try shot.pngRepresentation.write(to: URL(fileURLWithPath: shots).appendingPathComponent(name))
        for row in rows {
            let button = app.buttons[row].firstMatch
            XCTAssertTrue(button.exists, "\(name) lists \(row)")
            XCTAssertLessThan(try strongestHue(in: shot.image, at: button.frame), 0.25, "\(name): \(row) has a colour")
        }
        app.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.8)).tap()
        app.waitUntilGone(first, "\(name): the menu closes")
    }

    /// The widest gap between a pixel's colour channels in `frame`, from 0 (grey) to 1.
    private func strongestHue(in image: UIImage, at frame: CGRect) throws -> Double {
        let scale = image.scale
        let area = CGRect(x: frame.minX * scale, y: frame.minY * scale, width: frame.width * scale, height: frame.height * scale).integral
        let row = try XCTUnwrap(image.cgImage?.cropping(to: area))
        var pixels = [UInt8](repeating: 0, count: row.width * row.height * 4)
        let context = try XCTUnwrap(CGContext(data: &pixels, width: row.width, height: row.height, bitsPerComponent: 8, bytesPerRow: row.width * 4,
                                              space: CGColorSpaceCreateDeviceRGB(), bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue))
        context.draw(row, in: CGRect(x: 0, y: 0, width: row.width, height: row.height))
        var widest = 0
        for start in stride(from: 0, to: pixels.count, by: 4) {
            let rgb = pixels[start ..< start + 3]
            widest = max(widest, Int(rgb.max()!) - Int(rgb.min()!))
        }
        return Double(widest) / 255
    }
}
