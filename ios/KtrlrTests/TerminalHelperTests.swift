import KtrlrCore
import UIKit
import XCTest

@testable import Ktrlr

final class TerminalMetricsTests: XCTestCase {
    func testCellsAreWholeDevicePixels() {
        for size in stride(from: CGFloat(9), through: 24, by: 1) {
            for scale in [CGFloat(2), 3] {
                let metrics = TerminalMetrics(fontSize: size, scale: scale)
                XCTAssertEqual((metrics.cellWidth * scale).rounded(), metrics.cellWidth * scale, accuracy: 0.0001, "width at \(size) pt, \(scale)x")
                XCTAssertEqual((metrics.cellHeight * scale).rounded(), metrics.cellHeight * scale, accuracy: 0.0001, "height at \(size) pt, \(scale)x")
            }
        }
    }

    func testBiggerFontsMakeBiggerCellsAndFewerCells() {
        let small = TerminalMetrics(fontSize: 10, scale: 3)
        let large = TerminalMetrics(fontSize: 20, scale: 3)
        XCTAssertGreaterThan(large.cellWidth, small.cellWidth)
        XCTAssertGreaterThan(large.cellHeight, small.cellHeight)
        let screen = CGSize(width: 390, height: 600)
        XCTAssertGreaterThan(small.grid(in: screen).cols, large.grid(in: screen).cols)
        XCTAssertGreaterThan(small.grid(in: screen).rows, large.grid(in: screen).rows)
    }

    func testGridIsTheWholeCellsThatFit() {
        let metrics = TerminalMetrics(fontSize: 13, scale: 3)
        let grid = metrics.grid(in: CGSize(width: metrics.cellWidth * 40.5, height: metrics.cellHeight * 20.9))
        XCTAssertEqual(grid.cols, 40)
        XCTAssertEqual(grid.rows, 20)
    }

    func testFontSizeStaysInRange() {
        XCTAssertEqual(TerminalMetrics.clamp(2), 9)
        XCTAssertEqual(TerminalMetrics.clamp(99), 24)
        XCTAssertEqual(TerminalMetrics.clamp(13.4), 13)
        XCTAssertEqual(TerminalMetrics(fontSize: 99, scale: 3).fontSize, 24)
    }

    func testCellAtAPointStaysInsideTheGrid() {
        let metrics = TerminalMetrics(fontSize: 13, scale: 3)
        let inside = metrics.cell(at: CGPoint(x: metrics.cellWidth * 3.5, y: metrics.cellHeight * 2.5), cols: 40, rows: 20)
        XCTAssertEqual(inside.col, 3)
        XCTAssertEqual(inside.row, 2)
        let outside = metrics.cell(at: CGPoint(x: -50, y: 9999), cols: 40, rows: 20)
        XCTAssertEqual(outside.col, 0)
        XCTAssertEqual(outside.row, 19)
    }

    func testFontSizeIsRememberedAcrossLaunches() throws {
        let defaults = try XCTUnwrap(UserDefaults(suiteName: "terminal-font-size-test"))
        defaults.removePersistentDomain(forName: "terminal-font-size-test")
        XCTAssertEqual(TerminalFontSize.load(defaults), TerminalMetrics.defaultSize)
        TerminalFontSize.save(17, defaults)
        XCTAssertEqual(TerminalFontSize.load(defaults), 17)
        TerminalFontSize.save(400, defaults)
        XCTAssertEqual(TerminalFontSize.load(defaults), 24)
        defaults.removePersistentDomain(forName: "terminal-font-size-test")
    }
}

final class HardwareKeysTests: XCTestCase {
    private func action(_ code: UIKeyboardHIDUsage, _ characters: String = "", _ modifiers: UIKeyModifierFlags = []) -> HardwareKeyAction {
        HardwareKeys.action(keyCode: code, charactersIgnoringModifiers: characters, modifiers: modifiers)
    }

    private func key(_ code: TermKeyCode, ctrl: Bool = false, alt: Bool = false, shift: Bool = false) -> HardwareKeyAction {
        .send(TermKey(key: code, ctrl: ctrl, alt: alt, shift: shift))
    }

    func testNamedKeys() {
        XCTAssertEqual(action(.keyboardUpArrow), key(.up))
        XCTAssertEqual(action(.keyboardHome), key(.home))
        XCTAssertEqual(action(.keyboardEnd), key(.end))
        XCTAssertEqual(action(.keyboardPageUp), key(.pageUp))
        XCTAssertEqual(action(.keyboardPageDown), key(.pageDown))
        XCTAssertEqual(action(.keyboardEscape), key(.escape))
        XCTAssertEqual(action(.keyboardF5), key(.function(n: 5)))
        XCTAssertEqual(action(.keyboardDeleteOrBackspace), key(.backspace))
    }

    func testModifiersRideAlongOnNamedKeys() {
        XCTAssertEqual(action(.keyboardLeftArrow, "", [.alternate]), key(.left, alt: true))
        XCTAssertEqual(action(.keyboardRightArrow, "", [.control, .shift]), key(.right, ctrl: true, shift: true))
        XCTAssertEqual(action(.keyboardTab, "", [.shift]), key(.tab, shift: true))
    }

    func testCtrlAndAltLettersGoToTheEncoder() {
        XCTAssertEqual(action(.keyboardC, "c", [.control]), key(.character(text: "c"), ctrl: true))
        XCTAssertEqual(action(.keyboardB, "b", [.alternate]), key(.character(text: "b"), alt: true))
        XCTAssertEqual(action(.keyboardD, "d", [.control, .alternate]), key(.character(text: "d"), ctrl: true, alt: true))
    }

    func testPlainCharactersAreLeftToTheTextSystem() {
        XCTAssertEqual(action(.keyboardA, "a"), .passThrough)
        XCTAssertEqual(action(.keyboardA, "A", [.shift]), .passThrough)
        XCTAssertEqual(action(.keyboardLeftShift), .passThrough)
    }

    func testCommandCAndVAreCopyAndPasteAndOtherChordsDoNothing() {
        XCTAssertEqual(action(.keyboardC, "c", [.command]), .copy)
        XCTAssertEqual(action(.keyboardV, "v", [.command]), .paste)
        XCTAssertEqual(action(.keyboardK, "k", [.command]), .swallow)
        XCTAssertEqual(action(.keyboardUpArrow, "", [.command]), .swallow)
    }

    func testOnlyArrowsBackspaceAndPagingRepeat() {
        XCTAssertTrue(HardwareKeys.repeats(.keyboardDownArrow))
        XCTAssertTrue(HardwareKeys.repeats(.keyboardDeleteOrBackspace))
        XCTAssertFalse(HardwareKeys.repeats(.keyboardEscape))
        XCTAssertFalse(HardwareKeys.repeats(.keyboardA))
    }
}

final class ScrollMomentumTests: XCTestCase {
    func testACoastOverAProgramThatTakesTheWheelIgnoresTheScrollbarEnds() {
        XCTAssertTrue(ScrollMomentum.reachedEnd(appScrolls: false, atTop: true, atBottom: false))
        XCTAssertTrue(ScrollMomentum.reachedEnd(appScrolls: false, atTop: false, atBottom: true))
        XCTAssertFalse(ScrollMomentum.reachedEnd(appScrolls: false, atTop: false, atBottom: false))
        XCTAssertFalse(ScrollMomentum.reachedEnd(appScrolls: true, atTop: true, atBottom: true))
    }

    func testASlowReleaseDoesNotCoast() {
        XCTAssertFalse(ScrollMomentum(velocity: 10).isMoving)
    }

    func testSpeedDecaysUntilItStopsAndTheDistanceIsBounded() {
        var momentum = ScrollMomentum(velocity: 2000)
        var distance: CGFloat = 0
        var steps = 0
        while momentum.isMoving, steps < 10_000 {
            distance += momentum.advance(seconds: 1.0 / 60)
            steps += 1
        }
        XCTAssertFalse(momentum.isMoving)
        // v0 / -(1000 ln 0.998) = 2000 / 2.0 points.
        XCTAssertEqual(distance, 1000, accuracy: 60)
    }

    func testTheSameDistanceComesOutAtAnyFrameRate() {
        func travelled(step: TimeInterval) -> CGFloat {
            var momentum = ScrollMomentum(velocity: 1500)
            var distance: CGFloat = 0
            for _ in 0..<Int(1 / step) { distance += momentum.advance(seconds: step) }
            return distance
        }
        XCTAssertEqual(travelled(step: 1.0 / 60), travelled(step: 1.0 / 120), accuracy: 1)
    }

    func testDraggingDownGoesTheOtherWayThanDraggingUp() {
        var up = ScrollMomentum(velocity: -800)
        var down = ScrollMomentum(velocity: 800)
        XCTAssertLessThan(up.advance(seconds: 0.016), 0)
        XCTAssertGreaterThan(down.advance(seconds: 0.016), 0)
    }

    func testLinesKeepTheRemainder() {
        var lines = LineAccumulator()
        XCTAssertEqual(lines.lines(adding: 7, lineHeight: 10), 0)
        XCTAssertEqual(lines.lines(adding: 7, lineHeight: 10), 1)
        XCTAssertEqual(lines.lines(adding: -25, lineHeight: 10), -2)
        XCTAssertEqual(lines.lines(adding: -6, lineHeight: 10), 0)
        XCTAssertEqual(lines.lines(adding: -4, lineHeight: 10), -1)
    }
}

final class CompositionTests: XCTestCase {
    func testMarkedTextIsKeptUntilItIsCommitted() {
        var composition = TerminalComposition()
        composition.setMarked("にほ", selected: NSRange(location: 2, length: 0))
        XCTAssertTrue(composition.isComposing)
        XCTAssertEqual(composition.length, 2)
        XCTAssertEqual(composition.caret, 2)
        composition.setMarked("日本", selected: NSRange(location: 2, length: 0))
        XCTAssertEqual(composition.commit(), "日本")
        XCTAssertFalse(composition.isComposing)
        XCTAssertNil(composition.commit())
    }

    func testBackspaceEditsTheCompositionAndThenFallsThrough() {
        var composition = TerminalComposition()
        composition.setMarked("ni", selected: NSRange(location: 2, length: 0))
        XCTAssertTrue(composition.deleteBackward())
        XCTAssertEqual(composition.marked, "n")
        XCTAssertTrue(composition.deleteBackward())
        XCTAssertFalse(composition.deleteBackward())
    }

    func testTextIsReadInUTF16Offsets() {
        var composition = TerminalComposition()
        composition.setMarked("a日b", selected: NSRange(location: 0, length: 0))
        XCTAssertEqual(composition.text(from: 1, to: 2), "日")
        XCTAssertEqual(composition.text(from: 0, to: 99), "a日b")
    }

    func testCaretStaysInsideTheText() {
        var composition = TerminalComposition()
        composition.setMarked("abc", selected: NSRange(location: 40, length: 0))
        XCTAssertEqual(composition.caret, 3)
        composition.moveCaret(to: -5)
        XCTAssertEqual(composition.caret, 0)
    }

    func testTextRangesOrderTheirEnds() {
        let range = TermTextRange(5, 2)
        XCTAssertEqual((range.start as? TermTextPosition)?.offset, 2)
        XCTAssertEqual((range.end as? TermTextPosition)?.offset, 5)
        XCTAssertTrue(TermTextRange(3, 3).isEmpty)
    }
}

final class OutputAnnouncerTests: XCTestCase {
    private let start = Date(timeIntervalSince1970: 1000)

    func testOnlyNewLinesAreSpoken() {
        var announcer = OutputAnnouncer()
        XCTAssertEqual(announcer.update(lines: ["a", "b", ""], now: start), "a. b")
        XCTAssertNil(announcer.update(lines: ["a", "b", ""], now: start.addingTimeInterval(5)))
        XCTAssertEqual(announcer.update(lines: ["b", "c", ""], now: start.addingTimeInterval(10)), "c")
    }

    func testOutputInsideTheIntervalWaitsForIt() {
        var announcer = OutputAnnouncer(interval: 2)
        XCTAssertEqual(announcer.update(lines: ["a"], now: start), "a")
        XCTAssertNil(announcer.update(lines: ["a", "b"], now: start.addingTimeInterval(0.5)))
        XCTAssertTrue(announcer.hasPending)
        XCTAssertNil(announcer.speak(now: start.addingTimeInterval(1)))
        XCTAssertEqual(announcer.speak(now: start.addingTimeInterval(2.5)), "b")
        XCTAssertFalse(announcer.hasPending)
    }

    func testABurstIsCutToTheLastLines() {
        var announcer = OutputAnnouncer(interval: 1, maxLines: 2)
        XCTAssertEqual(announcer.update(lines: ["1", "2", "3", "4"], now: start), "3. 4")
    }
}

final class SpriteGeometryTests: XCTestCase {
    private let cell = CGSize(width: 8, height: 16)

    func testBlockElementsFillWholePixels() {
        let rects = SpriteGeometry.blockRects([TermRect(x0: 0, y0: 0.5, x1: 1, y1: 1)], cell: cell, scale: 3)
        XCTAssertEqual(rects, [CGRect(x: 0, y: 8, width: 8, height: 8)])
    }

    func testAHorizontalLineReachesBothCellEdges() {
        let rects = SpriteGeometry.lineRects(weights: [0, 1, 0, 1], cell: cell, scale: 3)
        let covered = rects.reduce(CGRect.null) { $0.union($1) }
        XCTAssertEqual(covered.minX, 0)
        XCTAssertEqual(covered.maxX, cell.width)
    }

    func testAVerticalLineReachesBothCellEdges() {
        let rects = SpriteGeometry.lineRects(weights: [1, 0, 1, 0], cell: cell, scale: 3)
        let covered = rects.reduce(CGRect.null) { $0.union($1) }
        XCTAssertEqual(covered.minY, 0)
        XCTAssertEqual(covered.maxY, cell.height)
    }

    func testHeavyLinesAreThickerAndDoubleLinesAreTwo() {
        let light = SpriteGeometry.lineRects(weights: [0, 1, 0, 0], cell: cell, scale: 3)
        let heavy = SpriteGeometry.lineRects(weights: [0, 2, 0, 0], cell: cell, scale: 3)
        let double = SpriteGeometry.lineRects(weights: [0, 3, 0, 0], cell: cell, scale: 3)
        XCTAssertGreaterThan(heavy[0].height, light[0].height)
        XCTAssertEqual(double.count, 2)
        XCTAssertGreaterThan(double[1].minY, double[0].maxY, "the two strokes of a double line leave a gap")
    }

    func testBrailleDrawsOneDotPerBit() {
        XCTAssertEqual(SpriteGeometry.brailleDots(0b1000_0001, cell: cell).count, 2)
        XCTAssertTrue(SpriteGeometry.brailleDots(0, cell: cell).isEmpty)
    }

    func testTheCoreClassifiesBoxDrawingAndBlocks() {
        if case .lines(let up, let right, let down, let left) = termSprite(text: "┌") {
            XCTAssertEqual([up, right, down, left], [0, 1, 1, 0])
        } else {
            XCTFail("┌ is box drawing")
        }
        if case .blocks = termSprite(text: "█") {} else { XCTFail("█ is a block") }
        if case .font = termSprite(text: "a") {} else { XCTFail("a comes from a font") }
    }
}
