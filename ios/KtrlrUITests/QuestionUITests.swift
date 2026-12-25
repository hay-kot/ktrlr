import XCTest

/// Questions of an agent in its terminal, answered on the terminal's page, against a scratch hub seeded by `fixture/question-hub.sh`. The
/// made-up agent keeps its blocked report after the last answer until the test writes its release file, so the page shows what it does while
/// the hub is slow to say that the question is answered. Needs TEST_RUNNER_KTRLR_POKE_DAEMON, _CORE, TEST_RUNNER_POKE_SHOT_DIR and
/// TEST_RUNNER_POKE_QUESTIONS (the seed script's scratch folder); skipped without them. Seed again before each run. Every wait is on
/// something the app shows, never on time.
final class QuestionUITests: XCTestCase {
    private struct Page {
        let app: XCUIApplication
        let shots: URL
        let release: URL
        let session: String

        var card: XCUIElement { app.descendants(matching: .any)["session-needs"].firstMatch }

        func option(_ label: String) -> XCUIElement {
            app.buttons.matching(NSPredicate(format: "identifier BEGINSWITH 'session-needs-option-' AND label BEGINSWITH %@", label)).firstMatch
        }

        func save(_ name: String) throws {
            try app.screenshot().pngRepresentation.write(to: shots.appendingPathComponent(name))
        }
    }

    private func open(_ session: String) throws -> Page {
        let env = ProcessInfo.processInfo.environment
        guard let daemon = env["KTRLR_POKE_DAEMON"], let core = env["KTRLR_POKE_CORE"], let shots = env["POKE_SHOT_DIR"], let folder = env["POKE_QUESTIONS"] else {
            throw XCTSkip("needs a poke hub seeded by fixture/question-hub.sh: see the comment of QuestionUITests")
        }
        continueAfterFailure = false
        let app = XCUIApplication()
        app.launchEnvironment = ["KTRLR_POKE_DAEMON": daemon, "KTRLR_POKE_CORE": core]
        app.launch()
        app.waitUntilConnected()
        let page = Page(app: app, shots: URL(fileURLWithPath: shots), release: URL(fileURLWithPath: folder).appendingPathComponent("\(session)/release"), session: session)
        openTerminal(page)
        XCTAssertTrue(page.card.waitForExistence(timeout: 30), "the question shows over the terminal")
        return page
    }

    private func openTerminal(_ page: Page) {
        let row = page.app.buttons["session-\(page.session)"]
        page.app.reach(row, "the seeded session is listed")
        row.tap()
        page.app.openPart("claude")
        XCTAssertTrue(page.app.terminalView.waitForExistence(timeout: 30), "the agent's terminal shows")
    }

    func testAnAnsweredQuestionLeavesAtOnceAndTheHeaderAndTheEdgeSwipeGoBack() throws {
        let page = try open("ask-one")
        try page.save("question-one.png")
        page.option("Spaces").tap()
        waitForTerminal(page, "GOT Spaces")
        try page.save("question-one-answered.png")
        page.app.waitUntilGone(page.card, "the answered question leaves while the hub still reports it")

        page.app.goBack()
        openTerminal(page)
        waitForTerminal(page, "GOT Spaces")
        XCTAssertFalse(page.card.exists, "it does not come back with the page")
        page.app.swipeFromLeftEdge()
        page.app.waitUntilGone(page.app.buttons["branch-back"], "the edge swipe goes back to the tree")
        try Data().write(to: page.release)
    }

    func testATallQuestionStaysUnderTheHeaderAndScrolls() throws {
        let page = try open("ask-tall")
        page.app.buttons["key-keyboard"].tap()
        try page.save("question-tall.png")
        let back = page.app.buttons["branch-back"]
        XCTAssertGreaterThanOrEqual(page.card.frame.minY, back.frame.maxY, "the question does not cover the header")
        let last = page.option("Change 8")
        XCTAssertFalse(last.isHittable, "the question is taller than its room")
        var swipes = 0
        while !last.isHittable, swipes < 8 {
            page.card.swipeUp()
            swipes += 1
        }
        try page.save("question-tall-end.png")
        last.tap()
        waitForTerminal(page, "GOT Change 8")
        page.app.waitUntilGone(page.card, "the answered question leaves")
        page.app.goBack()
        try Data().write(to: page.release)
    }

    func testEveryQuestionOfOneAskShowsAndIsAnsweredInOrder() throws {
        let page = try open("ask-several")
        try page.save("question-several-1.png")
        page.option("Catalog first").tap()

        let lint = page.option("Lint")
        XCTAssertTrue(lint.waitForExistence(timeout: 30), "the second question shows after the first is answered")
        try page.save("question-several-2.png")
        page.option("Unit tests").tap()
        lint.tap()
        page.app.buttons.matching(NSPredicate(format: "identifier BEGINSWITH 'session-needs-option-' AND identifier ENDSWITH '-submit'")).firstMatch.tap()

        XCTAssertTrue(page.option("Monday").waitForExistence(timeout: 30), "then the third")
        page.app.buttons.matching(NSPredicate(format: "identifier BEGINSWITH 'session-needs-option-' AND identifier ENDSWITH '-other'")).firstMatch.tap()
        let field = page.app.descendants(matching: .any).matching(NSPredicate(format: "identifier BEGINSWITH 'session-needs-option-' AND identifier ENDSWITH '-text'")).firstMatch
        XCTAssertTrue(field.waitForExistence(timeout: 30), "an answer of the person's own has a field")
        field.tap()
        field.typeText("Next week")
        try page.save("question-several-3.png")
        page.app.buttons.matching(NSPredicate(format: "identifier BEGINSWITH 'session-needs-option-' AND identifier ENDSWITH '-send'")).firstMatch.tap()

        let submit = page.option("Submit answers")
        XCTAssertTrue(submit.waitForExistence(timeout: 30), "the answers show before they go")
        try page.save("question-several-4.png")
        XCTAssertFalse(page.app.descendants(matching: .any)["needs-you-failed"].exists, "the typed answer went through")
        submit.tap()
        waitForTerminal(page, "GOT Catalog first; Unit tests, Lint; Next week")
        page.app.waitUntilGone(page.card, "nothing is left to answer")
        try page.save("question-several-answered.png")
        page.app.goBack()
        try Data().write(to: page.release)
    }

    /// The hub sees the agent work between the two. That one with no such gap shows too is `the_same_question_asked_again_at_once_is_another_item`
    /// in the core's tests/hub.rs and `testTheSameWordsAskedInALaterRoundAreAnotherQuestion`.
    func testTheSameQuestionAskedAgainShowsAgain() throws {
        let page = try open("ask-again")
        page.option("Retry").tap()
        XCTAssertTrue(page.option("Stop").waitForExistence(timeout: 30), "the second one shows, though it has the same words")
        try page.save("question-again.png")
        page.option("Stop").tap()
        waitForTerminal(page, "GOT Retry; Stop")
        page.app.waitUntilGone(page.card, "nothing is left to answer")
        page.app.goBack()
        try Data().write(to: page.release)
    }

    /// The terminal's visible text is its accessibility value.
    private func waitForTerminal(_ page: Page, _ text: String) {
        let shows = expectation(for: NSPredicate(format: "value CONTAINS %@", text), evaluatedWith: page.app.terminalView)
        XCTAssertEqual(XCTWaiter().wait(for: [shows], timeout: 60), .completed, "the terminal shows \(text): \(String(describing: page.app.terminalView.value))")
    }
}
