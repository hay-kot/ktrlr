import ObjectiveC
import XCTest

/// The chat's jump to latest button while the transcript still coasts from a flick, against a scratch hub that
/// ios/KtrlrUITests/fixture/chat-scroll-hub.sh seeds. Needs the poke variables and TEST_RUNNER_POKE_SCROLL_SESSION (the session's
/// name, scroll-chat); skipped without them. Every wait is on something the app shows.
final class ChatScrollUITests: XCTestCase {
    func testOneTapDuringACoastLandsAtTheEndAndTheChatFollowsAgain() throws {
        let env = ProcessInfo.processInfo.environment
        guard let daemon = env["KTRLR_POKE_DAEMON"], let core = env["KTRLR_POKE_CORE"], let session = env["POKE_SCROLL_SESSION"] else {
            throw XCTSkip("needs a poke hub with a long chat: see the comment of ChatScrollUITests")
        }
        continueAfterFailure = false
        let app = XCUIApplication()
        app.launchEnvironment = ["KTRLR_POKE_DAEMON": daemon, "KTRLR_POKE_CORE": core]
        app.launch()
        let row = app.buttons["session-\(session)"]
        XCTAssertTrue(row.waitForExistence(timeout: 60), "\(session) is listed")
        try waitFor(row, "isEnabled == true", "the hub is live, so the row opens")
        row.tap()
        let composer = any(app, "chat-composer")
        XCTAssertTrue(composer.waitForExistence(timeout: 60), "\(session) opens on Chat")
        try waitFor(text(app, "The history ends here."), "isHittable == true", "the chat opens at its end")

        // At rest the button works.
        flickToOlder(app)
        let jump = any(app, "chat-jump")
        XCTAssertTrue(jump.waitForExistence(timeout: 30), "away from the end, the jump to latest button shows")
        jump.tap()
        try waitFor(text(app, "The history ends here."), "isHittable == true", "a tap at rest lands at the end")

        // A long chat that coasts.
        try tapWhileCoasting(app, jump)
        try waitFor(text(app, "The history ends here."), "isHittable == true", "one tap during a coast lands at the very bottom")
        XCTAssertFalse(jump.exists, "with no button left")

        // The same while an answer streams in, and the chat follows the rest of it.
        composer.tap()
        composer.typeText("Go on")
        app.buttons["chat-send"].tap()
        XCTAssertTrue(text(app, "Line 20 of").waitForExistence(timeout: 60), "the answer streams")
        try tapWhileCoasting(app, jump)
        try waitFor(jump, "exists == false", "one tap during a coast lands at the end of a growing answer")
        XCTAssertFalse(text(app, "That was the last line.").exists, "the answer still streams")
        try waitFor(text(app, "That was the last line."), "isHittable == true", "the chat follows the answer to its last line")
        XCTAssertFalse(jump.exists, "and never left the end")
    }

    /// Flicks, checks that the list still moves, and taps the button in the same coast. The first flick only brings the button up, to
    /// read where it is: the keyboard moves it.
    private func tapWhileCoasting(_ app: XCUIApplication, _ jump: XCUIElement) throws {
        flickToOlder(app)
        XCTAssertTrue(jump.waitForExistence(timeout: 30), "away from the end, the jump to latest button shows")
        let frame = jump.frame
        let button = app.coordinate(withNormalizedOffset: .zero).withOffset(CGVector(dx: frame.midX, dy: frame.midY))
        let marker = text(app, "Step 120:")
        try withoutIdleWaits {
            flickToOlder(app)
            // The accessibility frames lag behind the list, so two reads in a row can answer the same place in the middle of a coast.
            let start = marker.frame.minY
            XCTAssertTrue((0..<8).contains { _ in marker.frame.minY != start }, "the list still coasts")
            button.tap()
        }
    }

    private func flickToOlder(_ app: XCUIApplication) {
        let from = app.coordinate(withNormalizedOffset: CGVector(dx: 0.4, dy: 0.28))
        let to = app.coordinate(withNormalizedOffset: CGVector(dx: 0.4, dy: 0.5))
        from.press(forDuration: 0, thenDragTo: to, withVelocity: XCUIGestureVelocity(3000), thenHoldForDuration: 0)
    }

    /// XCTest waits until the app's animations end before every event and query, so a tap would always find the list at rest, which
    /// hides the bug this test is for. No public switch turns the wait off, so this replaces it while `body` runs.
    private func withoutIdleWaits(_ body: () throws -> Void) throws {
        let process = try XCTUnwrap(NSClassFromString("XCUIApplicationProcess"), "XCTest's process class")
        let selectors = ["waitForQuiescenceIncludingAnimationsIdle:", "waitForQuiescenceIncludingAnimationsIdle:isPreEvent:"].map(NSSelectorFromString)
        let waits = selectors.compactMap { class_getInstanceMethod(process, $0) }
        XCTAssertFalse(waits.isEmpty, "XCTest renamed its idle wait")
        let skip: @convention(block) (AnyObject, Bool, Bool) -> Void = { _, _, _ in }
        let originals = waits.map { ($0, method_setImplementation($0, imp_implementationWithBlock(skip))) }
        defer { for (method, original) in originals { method_setImplementation(method, original) } }
        try body()
    }

    private func text(_ app: XCUIApplication, _ words: String) -> XCUIElement {
        app.staticTexts.matching(NSPredicate(format: "label CONTAINS %@", words)).firstMatch
    }

    private func any(_ app: XCUIApplication, _ id: String) -> XCUIElement {
        app.descendants(matching: .any).matching(identifier: id).element(boundBy: 0)
    }

    private func waitFor(_ element: XCUIElement, _ format: String, _ message: String) throws {
        let satisfied = expectation(for: NSPredicate(format: format), evaluatedWith: element)
        XCTAssertEqual(XCTWaiter().wait(for: [satisfied], timeout: 90), .completed, message)
    }
}
