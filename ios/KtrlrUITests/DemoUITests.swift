import XCTest

/// The demo, which needs no hub. TEST_RUNNER_POKE_SHOT_DIR, when set, receives screenshots, and `scripts/ios-store-shots` runs
/// `testStorePictures` with TEST_RUNNER_STORE_SHOT_DIR. Every wait is on something the app shows.
final class DemoUITests: XCTestCase {
    private static let dark = ["-appearance.mode", "dark"]
    private static let light = ["-appearance.mode", "light"]
    private static let largeText = ["-UIPreferredContentSizeCategoryName", "UICTContentSizeCategoryAccessibilityXXL"]

    override func setUp() {
        continueAfterFailure = false
    }

    private func launch(_ arguments: [String] = []) -> XCUIApplication {
        let app = XCUIApplication()
        app.launchEnvironment = ["KTRLR_RESET_DEVICES": "1"]
        app.launchArguments = arguments
        app.launch()
        XCTAssertTrue(app.buttons["empty-add-device"].waitForExistence(timeout: 60), "the app starts at first run")
        return app
    }

    private func startDemo(_ app: XCUIApplication) {
        let button = app.buttons["empty-try-demo"]
        XCTAssertTrue(button.waitForExistence(timeout: 30))
        button.tap()
        app.waitUntilConnected()
    }

    /// The strip and its Leave button are there, can be tapped, and have their own room above what `below` names.
    private func checkStrip(_ app: XCUIApplication, above below: XCUIElement, file: StaticString = #filePath, line: UInt = #line) {
        let strip = app.descendants(matching: .any)["demo-strip"].firstMatch
        let leave = app.buttons["demo-leave"]
        XCTAssertTrue(strip.waitForExistence(timeout: 30), "the strip is on the page", file: file, line: line)
        XCTAssertTrue(leave.isHittable, "Leave can be tapped", file: file, line: line)
        XCTAssertGreaterThanOrEqual(leave.frame.height, 44, file: file, line: line)
        XCTAssertGreaterThanOrEqual(leave.frame.width, 44, file: file, line: line)
        XCTAssertTrue(app.staticTexts["Demo. Nothing here is real."].exists, file: file, line: line)
        XCTAssertTrue(below.waitForExistence(timeout: 30), file: file, line: line)
        XCTAssertGreaterThanOrEqual(below.frame.minY, leave.frame.maxY - 1, "the strip covers nothing", file: file, line: line)
    }

    func testTheTreeAChatWithItsDiffAMessageAndAPermission() throws {
        let app = launch(Self.dark)
        startDemo(app)
        checkStrip(app, above: app.buttons["sidebar"])

        openSession(app, "dark-mode")
        checkStrip(app, above: app.buttons["branch-back"])
        openDiff(app)

        send(app, "Add a switch too")
        XCTAssertTrue(text(app, containing: "Add your computer to ktrlr").waitForExistence(timeout: 60), "the streamed answer arrives whole")
        XCTAssertTrue(text(app, containing: "no agent read your message").exists)
        app.goBack()

        openSession(app, "import-from-url")
        let allow = element(app, "chat-ask-option-1")
        XCTAssertTrue(allow.waitForExistence(timeout: 30), "the permission is docked")
        try save(app, "demo-permission-dark.png")
        allow.tap()
        XCTAssertTrue(text(app, containing: "The migration ran.").waitForExistence(timeout: 60), "the agent goes on")
        app.waitUntilGone(element(app, "chat-ask"), "the dock leaves with the answer")
    }

    func testAnAskFromNeedsYouAndATerminal() throws {
        let app = launch(Self.dark)
        startDemo(app)

        openNeedsYou(app)
        checkStrip(app, above: app.buttons["page-back"])
        let family = app.buttons.matching(NSPredicate(format: "identifier BEGINSWITH 'needs-option-' AND identifier ENDSWITH '-2' AND label CONTAINS 'Family'")).firstMatch
        XCTAssertTrue(family.waitForExistence(timeout: 30), "the ask lists its options")
        askButton(app, "reply").tap()
        XCTAssertTrue(askField(app, "reply").waitForExistence(timeout: 30), "Reply opens its field")
        XCTAssertFalse(family.isEnabled, "no option answers while a reply is written")
        askButton(app, "reply").tap()
        app.waitUntilGone(askField(app, "reply"), "Reply closes its field")
        XCTAssertTrue(family.isEnabled, "the options answer again")
        family.tap()
        app.waitUntilGone(family, "the answered ask leaves the list")
        // The turn the answer started finishes elsewhere, so a banner comes, under the strip.
        let banner = app.buttons["banner-finished"]
        XCTAssertTrue(banner.waitForExistence(timeout: 60), "the turn finishes while another page shows")
        checkStrip(app, above: banner)
        try save(app, "demo-banner-dark.png")
        banner.tap()
        XCTAssertTrue(text(app, containing: "it is. I put it in the middle").waitForExistence(timeout: 60), "the agent took the answer")
        app.goBack()

        openTerminal(app)
        checkStrip(app, above: app.buttons["branch-back"])
        typeHelp(app)
    }

    func testTheKeyboardCoversNoFieldOfAnAskNorItsButton() throws {
        for (look, name) in [(Self.dark, "dark"), (Self.light, "light")] {
            let app = launch(look)
            startDemo(app)
            openNeedsYou(app)
            let line = "Ask me again after the launch. "
            for (beside, words, last) in [("note", "Not in red, please.", "note-text"), ("reply", line, "send-reply"), ("reply", line + line, "send-reply")] {
                askButton(app, beside).tap()
                let field = askField(app, beside)
                XCTAssertTrue(field.waitForExistence(timeout: 30))
                let lowest = askElement(app, last)
                field.typeText(words)
                checkAboveKeyboard(app, field, "the \(beside) field, \(name)")
                checkAboveKeyboard(app, lowest, "\(last) with words in its field, \(name)")
                try save(app, "demo-needs-you-\(beside)-\(name).png")
                askButton(app, beside).tap()
                app.waitUntilGone(field, "the field closes")
            }
            let own = askElement(app, "other")
            for _ in 0..<6 where !own.isHittable { app.swipeUp() }
            own.tap()
            let typed = askElement(app, "text")
            XCTAssertTrue(typed.waitForExistence(timeout: 30))
            typed.typeText(line + line)
            checkAboveKeyboard(app, typed, "an answer in your own words, \(name)")
            checkAboveKeyboard(app, askElement(app, "send"), "its button, \(name)")
            try save(app, "demo-needs-you-own-words-\(name).png")

            askElement(app, "send").tap()
            let submit = askElement(app, "submit")
            XCTAssertTrue(submit.waitForExistence(timeout: 30), "the next question takes several picks")
            app.waitUntilGone(typed, "the first answer's field goes with its question")
            for _ in 0..<6 where !own.isHittable { app.swipeUp() }
            app.waitUntilStill(own)
            own.tap()
            XCTAssertTrue(typed.waitForExistence(timeout: 30))
            typed.typeText(line + line)
            checkAboveKeyboard(app, submit, "Submit under an answer in your own words, \(name)")
            try save(app, "demo-needs-you-submit-\(name).png")
            app.terminate()
        }
    }

    private func checkAboveKeyboard(_ app: XCUIApplication, _ element: XCUIElement, _ what: String, file: StaticString = #filePath, line: UInt = #line) {
        let keyboard = app.keyboards.firstMatch
        XCTAssertTrue(keyboard.waitForExistence(timeout: 30), "the keyboard is up", file: file, line: line)
        // The keyboard's frame leaves out the row of suggestions over its keys.
        let suggestions: CGFloat = 44
        // The simulator keeps it under the screen until the first letter is typed.
        let above = XCTNSPredicateExpectation(
            predicate: NSPredicate { _, _ in
                element.exists && keyboard.exists && keyboard.frame.maxY <= app.frame.maxY && element.frame.maxY <= keyboard.frame.minY - suggestions
            }, object: nil)
        let result = XCTWaiter().wait(for: [above], timeout: 15)
        XCTAssertEqual(result, .completed, "\(what) is above the keyboard: \(element.exists ? element.frame : .null) and \(keyboard.frame)", file: file, line: line)
    }

    func testAFeedACardAndItsArchive() throws {
        let app = launch(Self.dark)
        startDemo(app)
        openFeed(app, "Website")
        checkStrip(app, above: app.buttons["page-back"])

        let note = backupNote(app)
        XCTAssertTrue(note.waitForExistence(timeout: 30), "the feed lists its cards")
        note.tap()
        XCTAssertTrue(element(app, "card-title").waitForExistence(timeout: 30), "the card opens")
        XCTAssertTrue(text(app, containing: "Old photo copies take 96 GB").waitForExistence(timeout: 30), "with its whole text")
        app.buttons["card-archive"].tap()
        XCTAssertTrue(app.staticTexts["Archived"].waitForExistence(timeout: 30), "the hub's answer shows on the card")
        app.buttons["page-back"].tap()
        app.waitUntilGone(note, "an archived card leaves the feed")
        // It is under the last card, and the list draws only the rows near the screen.
        for _ in 0..<12 where !app.buttons["feed-archived"].isHittable { app.swipeUp() }
        app.buttons["feed-archived"].tap()
        for _ in 0..<3 where !note.exists { app.swipeUp() }
        XCTAssertTrue(note.waitForExistence(timeout: 30), "and is under Archived")
        note.swipeLeft()
        app.buttons["Bring back"].tap()
        // The card goes back to the top of the feed, and the list can then stand anywhere above its end.
        let empty = text(app, containing: "Nothing is archived")
        for _ in 0..<12 where !empty.waitForExistence(timeout: 1) { app.swipeUp() }
        XCTAssertTrue(empty.exists, "it is back in the feed")

        app.buttons["feed-settings"].tap()
        let muted = app.buttons.matching(NSPredicate(format: "identifier == 'notify-muted' OR label BEGINSWITH 'Muted'")).firstMatch
        XCTAssertTrue(muted.waitForExistence(timeout: 30), "the menu lists the choices")
        muted.tap()
        let quiet = XCTNSPredicateExpectation(predicate: NSPredicate(format: "value BEGINSWITH 'Muted'"), object: app.buttons["feed-settings"])
        XCTAssertEqual(XCTWaiter().wait(for: [quiet], timeout: 30), .completed, "the choice comes back from the hub")
    }

    func testAPairingLinkFromOutsideAsksBeforeItConnects() throws {
        let app = launch(Self.dark)
        let hub = #"{"v":1,"name":"Studio","user":"demo","host":"studio.example.net","host_key":"ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOMqqnkVzrm0SdG6UOoqKLsabgH5C9okWi0dh2l9GKJl"}"#
        let code = Data(hub.utf8).base64EncodedString().replacingOccurrences(of: "+", with: "-").replacingOccurrences(of: "/", with: "_").replacingOccurrences(of: "=", with: "")
        XCUIDevice.shared.system.open(try XCTUnwrap(URL(string: "ktrlr://pair#" + code)))
        // iOS asks first when another app opens the link.
        let confirm = app.buttons["trust-confirm"]
        let open = XCUIApplication(bundleIdentifier: "com.apple.springboard").buttons["Open"]
        let either = XCTNSPredicateExpectation(predicate: NSPredicate { _, _ in confirm.exists || open.exists }, object: nil)
        XCTAssertEqual(XCTWaiter().wait(for: [either], timeout: 30), .completed, "the link opens the app")
        if !confirm.exists { open.tap() }
        XCTAssertTrue(confirm.waitForExistence(timeout: 30), "the sheet asks whether to trust the hub")
        XCTAssertTrue(confirm.isEnabled, "and nothing connects yet")
        XCTAssertTrue(text(app, containing: "This key is from a link that opened Ktrlr").exists)
        try save(app, "pairing-link-outside.png")
        app.buttons["trust-cancel"].tap()
        XCTAssertTrue(app.buttons["add-device-by-hand"].waitForExistence(timeout: 30), "Cancel forgets the hub")
        app.buttons["add-device-cancel"].tap()
        XCTAssertTrue(app.buttons["empty-add-device"].waitForExistence(timeout: 30), "and none was added")
    }

    /// With the long note open the row leaves the screen before the list is put right, and without it the row stays on it.
    func testBringBackLeavesTheListWhereItStands() throws {
        for (name, first) in [("short", ["How the search move went"]), ("long", ["The new pricing page", "The weekly export finished"])] {
            let app = launch(Self.dark)
            startDemo(app)
            openFeed(app, "Website")
            // The others go first, so they are under the backup note in the archive: without them the list would end where it stands, and
            // move because it got shorter.
            for title in first + ["The nightly backup did not finish"] {
                let card = card(app, title)
                for _ in 0..<12 where !card.exists || !card.isHittable { nudge(app) }
                card.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0)).withOffset(CGVector(dx: 0, dy: 30)).tap()
                XCTAssertTrue(element(app, "card-title").waitForExistence(timeout: 30), "the card opens")
                app.buttons["card-archive"].tap()
                XCTAssertTrue(app.staticTexts["Archived"].waitForExistence(timeout: 30), "the hub's answer shows on the card")
                app.buttons["page-back"].tap()
                app.waitUntilGone(card, "an archived card leaves the feed")
                app.swipeDown()
                app.swipeDown()
            }
            let fold = app.buttons["feed-archived"]
            for _ in 0..<25 where !fold.exists || !fold.isHittable { nudge(app) }
            let above = card(app, "Rotate the deploy key before Friday")
            app.waitUntilStill(above)
            let folded = above.frame.minY
            let archived = backupNote(app)
            fold.tap()
            let opened = XCTNSPredicateExpectation(predicate: NSPredicate(format: "value == 'Open'"), object: fold)
            XCTAssertEqual(XCTWaiter().wait(for: [opened], timeout: 30), .completed, "the archive opens")
            app.waitUntilStill(above)
            XCTAssertEqual(above.frame.minY, folded, accuracy: 2, "and moves nothing over it, \(name)")
            for _ in 0..<12 where !archived.exists || archived.frame.midY > app.frame.height * 0.7 { nudge(app) }
            XCTAssertTrue(above.exists && above.isHittable, "an open card shows over the archive")
            // The rows leave under an opened card and come back where they were.
            above.tap()
            XCTAssertTrue(element(app, "card-title").waitForExistence(timeout: 30), "the card opens")
            app.buttons["page-back"].tap()
            app.waitUntilGone(element(app, "card-title"), "the card closes")
            app.waitUntilStill(above)
            let before = above.frame.minY
            try save(app, "bring-back-\(name)-before.png")

            drag(archived, from: 0.8, to: 0.45)
            let back = app.buttons["Bring back"]
            XCTAssertTrue(back.waitForExistence(timeout: 30))
            back.tap()
            let left = XCTNSPredicateExpectation(predicate: NSPredicate { _, _ in !archived.exists || !above.exists || archived.frame.minY < above.frame.minY }, object: nil)
            XCTAssertEqual(XCTWaiter().wait(for: [left], timeout: 30), .completed, "the card leaves the archive")
            XCTAssertTrue(above.waitForExistence(timeout: 30), "the card over the archive is still on the screen")
            app.waitUntilStill(above)
            try save(app, "bring-back-\(name)-after.png")
            XCTAssertEqual(above.frame.minY, before, accuracy: 2, "and has not moved, \(name)")
            app.terminate()
        }
    }

    private func card(_ app: XCUIApplication, _ title: String) -> XCUIElement {
        app.buttons.matching(NSPredicate(format: "identifier BEGINSWITH 'card-' AND label CONTAINS %@", title)).firstMatch
    }

    /// Scrolls a feed by a part of the screen, with no swing after it.
    private func nudge(_ app: XCUIApplication) {
        let place = { app.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: $0)) }
        place(0.7).press(forDuration: 0.05, thenDragTo: place(0.5), withVelocity: .slow, thenHoldForDuration: 0.2)
    }

    func testACardsSwipesAndUndo() throws {
        for (look, name) in [(Self.dark, "dark"), (Self.light, "light")] {
            let app = launch(look)
            startDemo(app)
            openNeedsYou(app)
            XCTAssertTrue(app.buttons.matching(NSPredicate(format: "identifier BEGINSWITH 'needs-option-'")).firstMatch.waitForExistence(timeout: 30), "the ask lists its answers")
            try save(app, "answers-\(name).png")
            app.buttons["page-back"].tap()
            openFeed(app, "Website")
            let first = app.buttons["card-note"].firstMatch
            XCTAssertTrue(first.waitForExistence(timeout: 30), "the feed lists its cards")
            let note = backupNote(app)
            XCTAssertTrue(note.waitForExistence(timeout: 30))
            try save(app, "feed-full-\(name).png")

            drag(note, from: 0.2, to: 0.55)
            let mark = app.buttons.matching(NSPredicate(format: "label == 'Read' OR label == 'Unread'")).firstMatch
            XCTAssertTrue(mark.waitForExistence(timeout: 30), "the swipe right offers the mark")
            try save(app, "swipe-read-\(name).png")
            let offered = mark.label
            mark.tap()
            app.waitUntilGone(mark, "the row closes")
            drag(note, from: 0.2, to: 0.55)
            let back = app.buttons[offered == "Read" ? "Unread" : "Read"]
            XCTAssertTrue(back.waitForExistence(timeout: 30), "the mark is the other way now")
            back.tap()

            drag(note, from: 0.8, to: 0.45)
            let archive = app.buttons["Archive"]
            XCTAssertTrue(archive.waitForExistence(timeout: 30), "the swipe left offers Archive")
            try save(app, "swipe-archive-\(name).png")
            archive.tap()
            let undo = app.buttons["Undo"]
            XCTAssertTrue(undo.waitForExistence(timeout: 30), "an archived card can come back")
            app.waitUntilGone(note, "the card left the feed")
            try save(app, "archive-undo-\(name).png")
            undo.tap()
            XCTAssertTrue(note.waitForExistence(timeout: 30), "and it is back")
        }
    }

    /// By its title: the feed has more notes, and after an archive the first one is another card.
    private func backupNote(_ app: XCUIApplication) -> XCUIElement {
        app.buttons.matching(NSPredicate(format: "identifier == 'card-note' AND label CONTAINS 'The nightly backup did not finish'")).firstMatch
    }

    /// Slow and held, so the row stays open and is not swiped through.
    private func drag(_ row: XCUIElement, from: CGFloat, to: CGFloat) {
        let place = { row.coordinate(withNormalizedOffset: CGVector(dx: $0, dy: 0.5)) }
        place(from).press(forDuration: 0.05, thenDragTo: place(to), withVelocity: .slow, thenHoldForDuration: 0.2)
    }

    func testSettingsLeaveAndARelaunch() throws {
        var app = launch()
        app.openSettings()
        let tryDemo = app.buttons["settings-try-demo"]
        XCTAssertTrue(tryDemo.waitForExistence(timeout: 30), "Settings offers the demo too")
        tryDemo.tap()
        app.waitUntilConnected()

        app.openSettings()
        checkStrip(app, above: app.buttons["page-back"])
        let hub = app.descendants(matching: .any).matching(NSPredicate(format: "label == 'Demo' OR label == 'Hub, Demo'")).firstMatch
        XCTAssertTrue(hub.exists, "the hub is named Demo")
        XCTAssertFalse(app.staticTexts["Debug bridge"].exists)
        XCTAssertTrue(app.buttons["settings-machines"].exists)
        XCTAssertTrue(app.buttons["settings-add-device"].exists)
        XCTAssertFalse(app.buttons["settings-try-demo"].exists)
        app.buttons["settings-leave-demo"].tap()
        checkFirstRun(app)

        startDemo(app)
        let section = app.buttons["section-Sessions"]
        XCTAssertTrue(section.waitForExistence(timeout: 30))
        section.tap()
        XCTAssertEqual(section.value as? String, "Folded")
        app.buttons["demo-leave"].tap()
        checkFirstRun(app)

        startDemo(app)
        XCTAssertTrue(section.waitForExistence(timeout: 30))
        XCTAssertEqual(section.value as? String, "Open", "a fold ends with the demo it was made in")
        openSession(app, "dark-mode")
        app.buttons["demo-leave"].tap()
        checkFirstRun(app)

        startDemo(app)
        app.terminate()
        app = launch()
        checkFirstRun(app)
    }

    func testScreenshotsInDark() throws {
        try screenshots(Self.dark, "dark")
    }

    func testScreenshotsInLight() throws {
        try screenshots(Self.light, "light")
    }

    func testTheStripAtALargeTextSize() throws {
        for (mode, name) in [(Self.dark, "dark"), (Self.light, "light")] {
            let app = launch(mode + Self.largeText)
            try save(app, "demo-first-run-large-\(name).png")
            app.buttons["empty-try-demo"].tap()
            app.waitUntilConnected()
            checkStrip(app, above: app.buttons["sidebar"])
            try save(app, "demo-tree-large-\(name).png")
            openSession(app, "dark-mode")
            checkStrip(app, above: app.buttons["branch-back"])
            try save(app, "demo-chat-large-\(name).png")
            app.terminate()
        }
    }

    private func screenshots(_ mode: [String], _ name: String) throws {
        guard ProcessInfo.processInfo.environment["POKE_SHOT_DIR"] != nil else { throw XCTSkip("saves screenshots only: needs TEST_RUNNER_POKE_SHOT_DIR") }
        let app = launch(mode)
        try save(app, "demo-first-run-\(name).png")
        startDemo(app)
        try save(app, "demo-tree-\(name).png")

        openSession(app, "dark-mode")
        openDiff(app)
        try save(app, "demo-chat-\(name).png")
        app.goBack()

        openNeedsYou(app)
        XCTAssertTrue(element(app, "needs-you-list").waitForExistence(timeout: 30))
        try save(app, "demo-needs-you-\(name).png")
        let gone = text(app, containing: "What should happen to the photos")
        for _ in 0..<6 where !gone.isHittable { app.swipeUp() }
        try save(app, "demo-needs-you-gone-\(name).png")
        app.buttons["page-back"].tap()

        for (feed, file) in [("Pull requests", "pulls"), ("Releases", "releases"), ("Numbers", "numbers"), ("Website", "website")] {
            openFeed(app, feed)
            try save(app, "demo-feed-\(file)-\(name).png")
            if feed == "Website" {
                let settled = text(app, containing: "Answered by demo")
                for _ in 0..<12 where !settled.exists || !settled.isHittable { app.swipeUp() }
                try save(app, "demo-feed-question-\(name).png")
            }
            app.buttons["page-back"].tap()
            XCTAssertTrue(element(app, "feed-list").waitForExistence(timeout: 30))
            try save(app, "demo-inbox-\(name).png")
            app.buttons["page-back"].tap()
        }

        openTerminal(app)
        typeHelp(app)
        try save(app, "demo-terminal-\(name).png")
        app.goBack()

        app.openSettings()
        XCTAssertTrue(app.buttons["settings-leave-demo"].waitForExistence(timeout: 30))
        try save(app, "demo-settings-\(name).png")
    }

    /// The pictures of the App Store page, in the order they show there (docs/app-store.md).
    func testStorePictures() throws {
        guard let directory = ProcessInfo.processInfo.environment["STORE_SHOT_DIR"] else { throw XCTSkip("takes the store's pictures: run mise run ios-store-shots") }
        func take(_ name: String, _ app: XCUIApplication) throws {
            try app.screenshot().pngRepresentation.write(to: URL(fileURLWithPath: directory).appendingPathComponent(name))
        }
        var app = launch(Self.dark)
        app.buttons["empty-add-device"].tap()
        XCTAssertTrue(app.buttons["add-device-by-hand"].waitForExistence(timeout: 30))
        try take("5-pair.png", app)
        app.terminate()

        app = launch(Self.dark)
        startDemo(app)
        try take("1-sessions.png", app)
        openSession(app, "dark-mode")
        openDiff(app)
        try take("2-chat.png", app)
        app.goBack()
        openNeedsYou(app)
        XCTAssertTrue(element(app, "needs-you-list").waitForExistence(timeout: 30))
        try take("3-needs-you.png", app)
        app.buttons["page-back"].tap()
        openTerminal(app)
        typeHelp(app)
        try take("4-terminal.png", app)
        app.terminate()

        app = launch(Self.light)
        startDemo(app)
        try take("6-light.png", app)
    }

    /// Follows the review notes in docs/app-store.md step by step, by the words they use. Change both together.
    func testTheStepsOfTheReviewNotes() throws {
        guard ProcessInfo.processInfo.environment["STORE_SHOT_DIR"] != nil else { throw XCTSkip("runs with the store's pictures: mise run ios-store-shots") }
        let app = launch()
        app.buttons["Try the demo"].tap()
        app.waitUntilConnected()

        openSession(app, "dark-mode")
        send(app, "Hello")
        XCTAssertTrue(text(app, containing: "no agent read your message").waitForExistence(timeout: 60), "the demo answers")
        app.goBack()

        openSession(app, "import-from-url")
        let allow = app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'Allow'")).firstMatch
        XCTAssertTrue(allow.waitForExistence(timeout: 30))
        allow.tap()
        XCTAssertTrue(text(app, containing: "The migration ran.").waitForExistence(timeout: 60))
        app.goBack()

        app.reach(app.buttons["section-Terminals"], "the tree has its Terminals section")
        openTerminal(app)
        typeHelp(app)

        app.buttons["Leave"].tap()
        checkFirstRun(app)
    }

    private func checkFirstRun(_ app: XCUIApplication, file: StaticString = #filePath, line: UInt = #line) {
        XCTAssertTrue(app.buttons["empty-add-device"].waitForExistence(timeout: 30), "back at first run", file: file, line: line)
        XCTAssertFalse(app.buttons["demo-leave"].exists, "no strip", file: file, line: line)
        XCTAssertFalse(app.buttons["page-back"].exists, "no page is left pushed", file: file, line: line)
        XCTAssertFalse(app.buttons["branch-back"].exists, "no chat is left pushed", file: file, line: line)
    }

    private func openSession(_ app: XCUIApplication, _ name: String) {
        let row = app.buttons["session-\(name)"]
        app.reach(row, "\(name) is in the tree")
        row.tap()
        XCTAssertTrue(element(app, "chat-composer").waitForExistence(timeout: 60), "\(name) opens on its chat")
    }

    /// The edit of the dark-mode chat is folded with the calls around it.
    private func openDiff(_ app: XCUIApplication) {
        let run = app.descendants(matching: .any).matching(NSPredicate(format: "identifier BEGINSWITH 'chat-run-'")).firstMatch
        XCTAssertTrue(run.waitForExistence(timeout: 30), "the calls fold into one line")
        run.tap()
        let edit = element(app, "chat-tool-seed-3")
        XCTAssertTrue(edit.waitForExistence(timeout: 30), "the edit has its row")
        edit.tap()
        XCTAssertTrue(element(app, "chat-diff-file").waitForExistence(timeout: 30), "the diff shows")
    }

    private func send(_ app: XCUIApplication, _ message: String) {
        let composer = element(app, "chat-composer")
        composer.tap()
        composer.typeText(message)
        let send = app.buttons["chat-send"]
        XCTAssertEqual(XCTWaiter().wait(for: [XCTNSPredicateExpectation(predicate: NSPredicate(format: "isEnabled == true"), object: send)], timeout: 30), .completed)
        send.tap()
        XCTAssertTrue(app.staticTexts[message].waitForExistence(timeout: 30), "the message shows")
    }

    private func openNeedsYou(_ app: XCUIApplication) {
        app.openSidebar()
        app.buttons["sidebar-needs-you"].tap()
        XCTAssertTrue(app.buttons["page-back"].waitForExistence(timeout: 30))
    }

    /// The Add a note or Reply button of the first ask in Needs you.
    private func askButton(_ app: XCUIApplication, _ beside: String) -> XCUIElement {
        app.buttons.matching(NSPredicate(format: "identifier BEGINSWITH 'needs-option-' AND identifier ENDSWITH %@", "-\(beside)")).firstMatch
    }

    private func askField(_ app: XCUIApplication, _ beside: String) -> XCUIElement { askElement(app, "\(beside)-text") }

    private func askElement(_ app: XCUIApplication, _ end: String) -> XCUIElement {
        app.descendants(matching: .any).matching(NSPredicate(format: "identifier BEGINSWITH 'needs-option-' AND identifier ENDSWITH %@", "-\(end)")).firstMatch
    }

    private func openFeed(_ app: XCUIApplication, _ name: String) {
        app.openSidebar()
        app.buttons["sidebar-inbox"].tap()
        let feed = app.buttons["feed-\(name)"]
        XCTAssertTrue(feed.waitForExistence(timeout: 30), "\(name) is in the feed list")
        feed.tap()
        XCTAssertTrue(element(app, "feed-cards").waitForExistence(timeout: 30))
    }

    private func openTerminal(_ app: XCUIApplication) {
        let row = app.buttons.matching(NSPredicate(format: "identifier BEGINSWITH 'terminal-'")).firstMatch
        app.reach(row, "the plain terminal is in the tree")
        row.tap()
        XCTAssertTrue(app.terminalView.waitForExistence(timeout: 60), "the terminal opens")
    }

    private func typeHelp(_ app: XCUIApplication) {
        let terminal = app.terminalView
        terminal.tap()
        terminal.typeText("help\n")
        let answered = XCTNSPredicateExpectation(predicate: NSPredicate(format: "value CONTAINS 'This shell is part of the demo'"), object: terminal)
        XCTAssertEqual(XCTWaiter().wait(for: [answered], timeout: 30), .completed, "the shell answers: \(String(describing: terminal.value))")
    }

    private func element(_ app: XCUIApplication, _ identifier: String) -> XCUIElement {
        app.descendants(matching: .any).matching(identifier: identifier).firstMatch
    }

    private func text(_ app: XCUIApplication, containing words: String) -> XCUIElement {
        app.staticTexts.matching(NSPredicate(format: "label CONTAINS %@", words)).firstMatch
    }

    private func save(_ app: XCUIApplication, _ name: String) throws {
        guard let directory = ProcessInfo.processInfo.environment["POKE_SHOT_DIR"] else { return }
        try FileManager.default.createDirectory(atPath: directory, withIntermediateDirectories: true)
        try app.screenshot().pngRepresentation.write(to: URL(fileURLWithPath: directory).appendingPathComponent(name))
    }
}
