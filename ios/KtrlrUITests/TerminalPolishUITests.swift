import CoreText
import XCTest

/// The terminal's scrollback, selection, glyphs, font size and key handling against a scratch hub running
/// ios/KtrlrUITests/fixture/fixture.sh. Needs TEST_RUNNER_KTRLR_POKE_DAEMON, _CORE and TEST_RUNNER_POKE_SHOT_DIR; skipped without them.
/// Every wait is on something the app shows, never on time.
final class TerminalPolishUITests: XCTestCase {
    private var daemon = ""
    private var core = ""
    private var shots = ""
    private var fixture = "bash fixture.sh"

    override func setUpWithError() throws {
        continueAfterFailure = false
        let env = ProcessInfo.processInfo.environment
        guard let daemon = env["KTRLR_POKE_DAEMON"], let core = env["KTRLR_POKE_CORE"], let shots = env["POKE_SHOT_DIR"] else {
            throw XCTSkip("needs a poke hub: set TEST_RUNNER_KTRLR_POKE_DAEMON, _CORE and TEST_RUNNER_POKE_SHOT_DIR")
        }
        (self.daemon, self.core, self.shots) = (daemon, core, shots)
        fixture = env["POKE_FIXTURE_NAME"] ?? fixture
    }

    // MARK: Scenarios

    func testScrollbackSelectionCopyPasteAndKeys() throws {
        let app = launch()
        let terminal = openFixture(app)
        try waitForText("Catalog first", in: terminal)
        try save(app, "term-cjk-emoji.png")

        for _ in 0..<3 { terminal.swipeDown(velocity: .fast) }
        let jump = app.buttons["jump-to-bottom"]
        XCTAssertTrue(jump.waitForExistence(timeout: 30), "a button offers the way back to the bottom")
        XCTAssertFalse(text(of: terminal).contains("Catalog first"), "the view scrolled up into history")
        try save(app, "term-scrolled.png")
        jump.tap()
        try waitForText("Catalog first", in: terminal)
        let gone = XCTWaiter().wait(for: [expectation(for: NSPredicate { _, _ in !app.buttons["jump-to-bottom"].exists }, evaluatedWith: app)], timeout: 30)
        XCTAssertEqual(gone, .completed, "the button goes away at the bottom")

        terminal.tap()
        let two = app.buttons["key-2"]
        XCTAssertTrue(two.waitForExistence(timeout: 30), "the key row shows with the keyboard")
        two.tap()
        try waitForText("chose 2", in: terminal)

        try longPress(on: "bravo", in: terminal)
        let copy = menuItem("Copy", in: app)
        XCTAssertTrue(copy.waitForExistence(timeout: 30), "the edit menu offers Copy")
        XCTAssertTrue(app.descendants(matching: .any)["selection-handle-end"].exists, "the selection has handles")
        try save(app, "term-selection.png")
        copy.tap()

        // Paste from the menu: a long press on blank space offers it.
        let blank = terminal.coordinate(withNormalizedOffset: CGVector(dx: 0.9, dy: 0.2))
        blank.press(forDuration: 1.0)
        let paste = menuItem("Paste", in: app)
        XCTAssertTrue(paste.waitForExistence(timeout: 30), "the edit menu offers Paste")
        paste.tap()
        terminal.typeText("\n")
        try waitForText("typed<bravo>", in: terminal)

        // Hardware keys: cmd+c and cmd+v copy and paste once, cmd+k types nothing, ctrl+c interrupts.
        try longPress(on: "charlie", in: terminal)
        XCTAssertTrue(menuItem("Copy", in: app).waitForExistence(timeout: 30))
        app.typeKey("c", modifierFlags: .command)
        app.typeKey("v", modifierFlags: .command)
        terminal.typeText("\n")
        try waitForText("typed<charlie>", in: terminal)
        app.typeKey("k", modifierFlags: .command)
        terminal.typeText("x\n")
        try waitForText("typed<x>", in: terminal)
        app.typeKey("c", modifierFlags: .control)
        try waitForText("got-int", in: terminal)
    }

    func testPinchChangesTheGridAndTheSizeIsRemembered() throws {
        var app = launch()
        var terminal = openFixture(app)
        try waitForText("Catalog first", in: terminal)
        terminal.tap()
        app.buttons["key-2"].tap()
        try waitForText("chose 2", in: terminal)
        terminal.typeText("size\n")
        try waitForText("size<", in: terminal)
        let before = try XCTUnwrap(lastSize(in: text(of: terminal), prefix: "size"))

        terminal.pinch(withScale: 1.6, velocity: 1)
        terminal.typeText("size\n")
        let wider = expectation(for: NSPredicate { _, _ in (self.lastSize(in: self.text(of: terminal), prefix: "winch")?.cols ?? .max) < before.cols }, evaluatedWith: terminal)
        XCTAssertEqual(XCTWaiter().wait(for: [wider], timeout: 60), .completed, "a bigger font leaves fewer columns")
        try save(app, "term-pinched.png")

        // A new launch without the test's own font size reads the one the pinch saved.
        let afterPinch = try XCTUnwrap(lastSize(in: text(of: terminal), prefix: "winch"))
        app.terminate()
        app = launch(fontSize: nil)
        terminal = openFixture(app)
        try waitForText("Catalog first", in: terminal)
        terminal.tap()
        app.buttons["key-2"].tap()
        terminal.typeText("size\n")
        let remembered = expectation(for: NSPredicate { _, _ in self.lastSize(in: self.text(of: terminal), prefix: "size")?.cols == afterPinch.cols }, evaluatedWith: terminal)
        XCTAssertEqual(XCTWaiter().wait(for: [remembered], timeout: 60), .completed, "the pinched size is kept across launches")
    }

    func testMarkedTextShowsOverAtTheCursor() throws {
        let app = launch(environment: ["KTRLR_POKE_IME_DEMO": "にほんご"])
        let terminal = openFixture(app)
        try waitForText("Catalog first", in: terminal)
        let overlay = app.staticTexts["composition"]
        XCTAssertTrue(overlay.waitForExistence(timeout: 30), "the composition shows")
        try save(app, "term-ime.png")
    }

    func testABurstOfOutputDoesNotFreezeTheApp() throws {
        let app = launch()
        let terminal = openFixture(app)
        try waitForText("Catalog first", in: terminal)
        terminal.tap()
        app.buttons["key-2"].tap()
        try waitForText("chose 2", in: terminal)
        terminal.typeText("burst\n")

        var slowest: TimeInterval = 0
        let start = Date()
        while !text(of: terminal).contains("BURST-DONE") {
            let asked = Date()
            _ = app.buttons["key-esc"].exists
            slowest = max(slowest, Date().timeIntervalSince(asked))
            XCTAssertLessThan(Date().timeIntervalSince(start), 180, "the burst finished")
        }
        print("BURST seq 1 100000: finished in \(Date().timeIntervalSince(start)) s; the slowest answer from the app took \(slowest) s")
        XCTAssertLessThan(slowest, 5, "the app answered while output streamed in")
        terminal.swipeDown(velocity: .fast)
        XCTAssertTrue(app.buttons["jump-to-bottom"].waitForExistence(timeout: 30), "the history of the burst scrolls")
    }

    // MARK: Helpers

    private func launch(fontSize: Int? = 13, environment: [String: String] = [:]) -> XCUIApplication {
        let app = XCUIApplication()
        app.launchArguments = fontSize.map { ["-terminal.fontSize", String($0)] } ?? []
        app.launchEnvironment = ["KTRLR_POKE_DAEMON": daemon, "KTRLR_POKE_CORE": core].merging(environment) { $1 }
        app.launch()
        return app
    }

    private func openFixture(_ app: XCUIApplication) -> XCUIElement {
        let row = app.buttons["terminal-\(fixture)"]
        XCTAssertTrue(row.waitForExistence(timeout: 60), "the fixture terminal is listed")
        row.tap()
        app.waitForBranchTitle(fixture)
        // The header's terminal icon has the same identifier: the system names a symbol's image after the symbol.
        return app.descendants(matching: .any).matching(identifier: "terminal").firstMatch
    }

    /// The edit menu's item: the menu lists it under more than one element.
    private func menuItem(_ title: String, in app: XCUIApplication) -> XCUIElement {
        app.descendants(matching: .any).matching(identifier: title).firstMatch
    }

    private func text(of terminal: XCUIElement) -> String {
        terminal.value as? String ?? ""
    }

    private func waitForText(_ text: String, in terminal: XCUIElement) throws {
        let holdsText = expectation(for: NSPredicate(format: "value CONTAINS %@", text), evaluatedWith: terminal)
        XCTAssertEqual(XCTWaiter().wait(for: [holdsText], timeout: 60), .completed, "the terminal shows \(text)")
    }

    /// The last "size<rows cols>" or "winch<rows cols>" the fixture printed.
    private func lastSize(in text: String, prefix: String) -> (rows: Int, cols: Int)? {
        guard let line = text.components(separatedBy: "\n").last(where: { $0.contains("\(prefix)<") && $0.contains(">") }),
              let open = line.range(of: "\(prefix)<"), let close = line.range(of: ">", range: open.upperBound..<line.endIndex)
        else { return nil }
        let numbers = line[open.upperBound..<close.lowerBound].split(separator: " ").compactMap { Int($0) }
        return numbers.count == 2 ? (numbers[0], numbers[1]) : nil
    }

    /// Presses on the middle of `word` where it is on screen. The cell size is the app's own at 13 pt: Menlo's advance and line
    /// height rounded to whole device pixels (ios/Ktrlr/Terminal/TerminalMetrics.swift).
    private func longPress(on word: String, in terminal: XCUIElement) throws {
        let lines = text(of: terminal).components(separatedBy: "\n")
        let row = try XCTUnwrap(lines.lastIndex { $0.contains(word) }, "\(word) is on screen")
        let col = try XCTUnwrap(lines[row].range(of: word)).lowerBound.utf16Offset(in: lines[row])
        let cell = Self.cell()
        let point = CGVector(dx: (CGFloat(col) + CGFloat(word.count) / 2) * cell.width, dy: (CGFloat(row) + 0.5) * cell.height)
        terminal.coordinate(withNormalizedOffset: .zero).withOffset(point).press(forDuration: 1.0)
    }

    private static func cell() -> CGSize {
        let scale = UIScreen.main.scale
        let font = (UIFont(name: "Menlo-Regular", size: 13) ?? .monospacedSystemFont(ofSize: 13, weight: .regular)) as CTFont
        var glyph = CTFontGetGlyphWithName(font, "M" as CFString)
        var advance = CGSize.zero
        CTFontGetAdvancesForGlyphs(font, .horizontal, &glyph, &advance, 1)
        let height = CTFontGetAscent(font) + CTFontGetDescent(font) + CTFontGetLeading(font)
        return CGSize(width: (advance.width * scale).rounded() / scale, height: (height * scale).rounded(.up) / scale)
    }

    private func save(_ app: XCUIApplication, _ name: String) throws {
        try app.screenshot().pngRepresentation.write(to: URL(fileURLWithPath: shots).appendingPathComponent(name))
    }
}
