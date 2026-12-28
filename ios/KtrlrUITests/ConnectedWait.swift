import XCTest

/// Looks at `condition` every `interval` seconds until it holds or `timeout` passes. XCTest's own waits (waitForExistence,
/// XCTWaiter on a predicate) look once a second, so each one took a whole second even when the condition already held: about
/// 25 of the 32 s of a demo test went there.
func poll(_ timeout: TimeInterval, every interval: TimeInterval = 0.1, _ condition: () -> Bool) -> Bool {
    let deadline = Date(timeIntervalSinceNow: timeout)
    while !condition() {
        if Date() >= deadline { return false }
        RunLoop.current.run(until: Date(timeIntervalSinceNow: interval))
    }
    return true
}

extension XCUIElement {
    /// `waitForExistence(timeout:)` without its one-second steps (`poll`).
    /// Nonisolated like the call it stands in for, so it works inside XCTAssert's autoclosures. UI tests run on the main thread.
    nonisolated func appears(within timeout: TimeInterval) -> Bool {
        MainActor.assumeIsolated { poll(timeout) { exists } }
    }
}

extension XCUIApplication {
    /// Waits until the hub is connected: the New menu in the tree's header is enabled only then.
    func waitUntilConnected(file: StaticString = #filePath, line: UInt = #line) {
        let new = buttons["new"]
        XCTAssertTrue(poll(60) { new.exists && new.isEnabled }, "the New menu is enabled, so the hub is connected", file: file, line: line)
    }

    /// Waits until `element` has the same frame twice in a row: a tap on a list that still scrolls stops the scroll and does nothing else.
    func waitUntilStill(_ element: XCUIElement, file: StaticString = #filePath, line: UInt = #line) {
        var last = CGRect.null
        // Far enough apart that a list near the end of its deceleration still moves between two looks.
        let still = poll(30, every: 0.5) {
            defer { last = element.frame }
            return element.frame == last
        }
        XCTAssertTrue(still, "the element stops moving", file: file, line: line)
    }

    /// Scrolls the tree until `row` is in it and clear of the header and the connection strip: the list holds only the rows near the screen,
    /// and one under the strip counts as hittable while a tap there lands on the strip.
    func reach(_ row: XCUIElement, _ message: String, timeout: TimeInterval = 60, file: StaticString = #filePath, line: UInt = #line) {
        let tree = descendants(matching: .any)["tree"].firstMatch
        XCTAssertTrue(tree.appears(within: 30), "the tree is on the screen", file: file, line: line)
        let bottom = tree.frame.maxY - 60
        let isClear = { row.exists && row.frame.minY > tree.frame.minY + 48 && row.frame.maxY < bottom }
        let deadline = Date(timeIntervalSinceNow: timeout)
        repeat {
            for goesDown in [true, false] {
                for _ in 0 ..< 5 {
                    if isClear() { return }
                    if goesDown { tree.swipeUp(velocity: .slow) } else { tree.swipeDown(velocity: .slow) }
                }
            }
        } while Date() < deadline
        XCTAssertTrue(isClear(), message, file: file, line: line)
    }

    /// The terminal on screen. The header's terminal icon is an image with the same identifier (the system names a symbol's image after the symbol), so the query names the type.
    var terminalView: XCUIElement {
        textViews["terminal"]
    }

    /// The header's title of the session or terminal on screen whose name contains `name`.
    func branchTitle(_ name: String) -> XCUIElement {
        descendants(matching: .any).matching(NSPredicate(format: "identifier == 'branch-title' AND label CONTAINS %@", name)).firstMatch
    }

    @discardableResult
    func waitForBranchTitle(_ name: String, timeout: TimeInterval = 30, file: StaticString = #filePath, line: UInt = #line) -> XCUIElement {
        let title = branchTitle(name)
        XCTAssertTrue(title.appears(within: timeout), "the screen of \(name) opens", file: file, line: line)
        return title
    }

    /// Goes back from a session or terminal to the tree, and waits until the header is gone.
    func goBack(file: StaticString = #filePath, line: UInt = #line) {
        let back = buttons["branch-back"]
        XCTAssertTrue(poll(30) { back.exists && back.isHittable }, "the header has its back button", file: file, line: line)
        // A screen still pushing in drops the tap: the one-second waits used to hide that.
        waitUntilStill(back, file: file, line: line)
        back.tap()
        waitUntilGone(back, "the screen closes", file: file, line: line)
    }

    /// Opens the branch under the header of the session on screen.
    @discardableResult
    func openBranch(file: StaticString = #filePath, line: UInt = #line) -> XCUIElement {
        let title = descendants(matching: .any).matching(identifier: "branch-title").firstMatch
        XCTAssertTrue(title.appears(within: 30), "the header has its title", file: file, line: line)
        title.tap()
        let branch = descendants(matching: .any)["branch"]
        XCTAssertTrue(branch.appears(within: 30), "a tap on the title opens the branch", file: file, line: line)
        return branch
    }

    /// Closes the open branch from the scrim, low on the screen where the branch's rows do not reach.
    func closeBranch(file: StaticString = #filePath, line: UInt = #line) {
        let close = buttons["branch-close"]
        XCTAssertTrue(close.appears(within: 30), "the open branch has its scrim", file: file, line: line)
        close.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.95)).tap()
        waitUntilGone(close, "the branch closes", file: file, line: line)
    }

    /// Shows one part of the session on screen: opens the branch, taps the part, and waits until the branch has closed.
    func openPart(_ part: String, file: StaticString = #filePath, line: UInt = #line) {
        openBranch(file: file, line: line)
        let row = buttons["branch-part-\(part)"]
        XCTAssertTrue(row.appears(within: 30), "the branch lists \(part)", file: file, line: line)
        row.tap()
        waitUntilGone(buttons["branch-close"], "the branch closes on the part", file: file, line: line)
    }

    /// Opens the sidebar from its button in the tree's header.
    func openSidebar(file: StaticString = #filePath, line: UInt = #line) {
        let button = buttons["sidebar"]
        XCTAssertTrue(button.appears(within: 30), "the tree has its sidebar button", file: file, line: line)
        button.tap()
        XCTAssertTrue(buttons["sidebar-settings"].appears(within: 30), "the sidebar opens", file: file, line: line)
    }

    /// Pushes Settings from the sidebar.
    func openSettings(file: StaticString = #filePath, line: UInt = #line) {
        openSidebar(file: file, line: line)
        buttons["sidebar-settings"].tap()
        XCTAssertTrue(buttons["page-back"].appears(within: 30), "Settings opens under its own header", file: file, line: line)
    }

    /// Goes back from Settings to the tree with the header's back button.
    func closeSettings(file: StaticString = #filePath, line: UInt = #line) {
        let back = buttons["page-back"]
        back.tap()
        waitUntilGone(back, "Settings closes", file: file, line: line)
    }

    /// Pulls the tree down until the filter row shows, and returns its field.
    @discardableResult
    func pullToFilter(file: StaticString = #filePath, line: UInt = #line) -> XCUIElement {
        let tree = descendants(matching: .any)["tree"].firstMatch
        XCTAssertTrue(tree.appears(within: 30), "the tree is on the screen", file: file, line: line)
        let field = textFields["filter"]
        let deadline = Date(timeIntervalSinceNow: 60)
        while !field.exists, Date() < deadline {
            tree.swipeDown(velocity: .slow)
        }
        XCTAssertTrue(field.exists, "a pull on the tree shows the filter", file: file, line: line)
        return field
    }

    /// A swipe from the left edge of the screen to the right.
    func swipeFromLeftEdge() {
        coordinate(withNormalizedOffset: CGVector(dx: 0.005, dy: 0.5)).press(forDuration: 0.1, thenDragTo: coordinate(withNormalizedOffset: CGVector(dx: 0.8, dy: 0.5)))
    }

    func waitUntilGone(_ element: XCUIElement, _ message: String, file: StaticString = #filePath, line: UInt = #line) {
        XCTAssertTrue(poll(30) { !element.exists }, message, file: file, line: line)
    }
}
