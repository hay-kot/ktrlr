import XCTest

/// The in-app banner against a scratch hub whose sessions run made-up agents that act when the test creates a file (see the
/// variables): one question is there from the start (no banner for what the app finds when it loads), one appears mid-test (a
/// banner with one-tap options, answered from the banner), two appear together (one banner and "+1 more"; a swipe up dismisses
/// each), and one session finishes a turn (a quiet banner that opens the session). Needs TEST_RUNNER_KTRLR_POKE_DAEMON, _CORE,
/// TEST_RUNNER_POKE_SHOT_DIR, TEST_RUNNER_POKE_BANNER_DIR (the folder the agents watch, for files go-1, go-2 and go-3),
/// TEST_RUNNER_POKE_BANNER_ONE, _TWO, _THREE and _DONE (session names); skipped without them. Every wait is on something the app
/// shows, never on time.
final class BannerUITests: XCTestCase {
    func testABannerShowsForANewQuestionAnswersItQueuesAndDismissesAndNotesAFinishedTurn() throws {
        let env = ProcessInfo.processInfo.environment
        guard let daemon = env["KTRLR_POKE_DAEMON"], let core = env["KTRLR_POKE_CORE"], let shots = env["POKE_SHOT_DIR"],
            let folder = env["POKE_BANNER_DIR"], let one = env["POKE_BANNER_ONE"], let two = env["POKE_BANNER_TWO"],
            let three = env["POKE_BANNER_THREE"], let done = env["POKE_BANNER_DONE"]
        else {
            throw XCTSkip("needs a poke hub with banner agents: see the comment of BannerUITests")
        }
        continueAfterFailure = false
        let app = XCUIApplication()
        app.launchEnvironment = ["KTRLR_POKE_DAEMON": daemon, "KTRLR_POKE_CORE": core]
        app.launch()

        // What the app finds when it loads is not new.
        let chip = app.buttons["chip-needs-you"]
        XCTAssertTrue(chip.waitForExistence(timeout: 60), "the Sessions chip shows")
        try waitFor(chip, "label CONTAINS '1'", "the question that was there from the start is counted")
        let banner = app.descendants(matching: .any)["banner"]
        XCTAssertFalse(banner.exists, "no banner for it")

        // A new question: a banner over the Sessions tab with its options.
        try go(1, in: folder)
        XCTAssertTrue(banner.waitForExistence(timeout: 60), "a banner shows for the new question")
        let open = app.buttons["banner-open"]
        XCTAssertTrue(open.label.contains(one), "it names the session: \(open.label)")
        XCTAssertTrue(open.label.contains("Ship the migration now or after review?"), "and asks the question: \(open.label)")
        let second = optionButton(app, 2)
        XCTAssertTrue(second.exists, "the second option is a button")
        XCTAssertGreaterThanOrEqual(second.frame.height, 44, "a target of at least 44 pt")
        try save(app, shots, "banner.png")
        second.tap()
        try waitFor(banner, "exists == false", "the banner goes once the answer is in")
        try waitFor(chip, "label CONTAINS '1'", "the answered question left the count")

        // Two at once: one banner and the count of the rest.
        try go(2, in: folder)
        XCTAssertTrue(banner.waitForExistence(timeout: 60), "a banner shows")
        let more = app.buttons["banner-more"]
        XCTAssertTrue(more.waitForExistence(timeout: 60), "with the count of the question behind it")
        XCTAssertTrue(more.label.contains("1 more"), "one more: \(more.label)")
        let first = open.label
        try save(app, shots, "banner-more.png")

        // A swipe up dismisses the banner, and the next one shows.
        banner.swipeUp()
        let changed = expectation(for: NSPredicate { _, _ in open.exists && open.label != first }, evaluatedWith: nil)
        XCTAssertEqual(XCTWaiter().wait(for: [changed], timeout: 60), .completed, "the other question shows")
        XCTAssertTrue((open.label.contains(two) || open.label.contains(three)) && open.label != first, "it is the other session's")
        XCTAssertFalse(more.exists, "nothing is left behind it")
        banner.swipeUp()
        try waitFor(banner, "exists == false", "a second swipe up clears it")
        XCTAssertTrue(chip.label.contains("3"), "the questions are still in Needs you: \(chip.label)")

        // A finished turn: a quiet banner that opens the session.
        try go(3, in: folder)
        let finished = app.descendants(matching: .any)["banner-finished"]
        XCTAssertTrue(finished.waitForExistence(timeout: 60), "a banner shows for the turn that ended")
        XCTAssertTrue(finished.label.contains(done), "it names the session: \(finished.label)")
        XCTAssertFalse(app.buttons["banner-open"].exists, "no buttons on it")
        try save(app, shots, "banner-finished.png")
        finished.tap()
        XCTAssertTrue(app.navigationBars[done].waitForExistence(timeout: 30), "a tap opens the session")
        try waitFor(finished, "exists == false", "the banner went with the tap")
    }

    private func optionButton(_ app: XCUIApplication, _ number: Int) -> XCUIElement {
        app.buttons.matching(NSPredicate(format: "identifier BEGINSWITH 'banner-option-' AND identifier ENDSWITH '-\(number)'")).firstMatch
    }

    private func go(_ number: Int, in folder: String) throws {
        try Data().write(to: URL(fileURLWithPath: folder).appendingPathComponent("go-\(number)"))
    }

    private func waitFor(_ element: XCUIElement, _ format: String, _ message: String) throws {
        let satisfied = expectation(for: NSPredicate(format: format), evaluatedWith: element)
        XCTAssertEqual(XCTWaiter().wait(for: [satisfied], timeout: 60), .completed, message)
    }

    private func save(_ app: XCUIApplication, _ directory: String, _ name: String) throws {
        try app.screenshot().pngRepresentation.write(to: URL(fileURLWithPath: directory).appendingPathComponent(name))
    }
}
