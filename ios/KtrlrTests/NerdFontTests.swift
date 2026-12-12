import CoreGraphics
import XCTest

@testable import Ktrlr

final class NerdFontTests: XCTestCase {
    func testTheBundledFontHasPromptIcons() {
        XCTAssertNotNil(NerdFont.font(size: 13), "SymbolsNerdFont-Regular.ttf is in the app bundle")
        for scalar in [0xF015, 0xE0A0, 0xF121].compactMap(Unicode.Scalar.init) {
            XCTAssertNotNil(NerdFont.glyphBounds(for: scalar), String(scalar.value, radix: 16))
        }
        XCTAssertNil(NerdFont.glyphBounds(for: "a"))
    }

    func testPrivateUseAreasAreIcons() {
        XCTAssertTrue(NerdFont.isIcon("\u{E0A0}"))
        XCTAssertTrue(NerdFont.isIcon("\u{F8FF}"))
        XCTAssertTrue(NerdFont.isIcon(Unicode.Scalar(0xF0001)!))
        XCTAssertFalse(NerdFont.isIcon("a"))
        XCTAssertFalse(NerdFont.isIcon("\u{2500}"))
    }

    func testAnIconIsCentredInItsCellAndWithRoomMayBeWider() {
        let bounds = CGRect(x: 4, y: -10, width: 80, height: 80)
        let cell = CGSize(width: 8, height: 17)
        let one = NerdFont.fit(bounds: bounds, cell: cell, room: 1)
        let two = NerdFont.fit(bounds: bounds, cell: cell, room: 2)
        XCTAssertGreaterThanOrEqual(two.scale, one.scale)
        XCTAssertLessThanOrEqual(two.scale * bounds.height, cell.height * 0.72 + 0.0001)
        let drawnLeft = one.originX + bounds.minX * one.scale
        let drawnRight = one.originX + bounds.maxX * one.scale
        XCTAssertEqual(drawnLeft + (cell.width - drawnRight), 2 * drawnLeft, accuracy: 0.0001)
        let top = one.baseline - bounds.maxY * one.scale
        let bottom = one.baseline - bounds.minY * one.scale
        XCTAssertEqual(top, cell.height - bottom, accuracy: 0.0001)
    }
}

final class PowerlineTests: XCTestCase {
    private let cell = CGRect(x: 10, y: 20, width: 8, height: 17)

    func testTheSeparatorRangeAndWhichShapesAreFilled() {
        XCTAssertTrue(Powerline.contains("\u{E0B0}"))
        XCTAssertTrue(Powerline.contains("\u{E0BF}"))
        XCTAssertFalse(Powerline.contains("\u{E0AF}"))
        XCTAssertFalse(Powerline.contains("\u{E0C0}"))
        XCTAssertTrue(Powerline.isSolid("\u{E0B0}"))
        XCTAssertFalse(Powerline.isSolid("\u{E0B1}"))
    }

    func testEveryShapeStaysInItsCellHeightAndAFilledOneReachesPastItsSides() {
        for value in UInt32(0xE0B0)...0xE0BF {
            let scalar = Unicode.Scalar(value)!
            let box = Powerline.path(for: scalar, in: cell, scale: 3).boundingBoxOfPath
            XCTAssertGreaterThanOrEqual(box.minY, cell.minY - 0.0001, "\(value)")
            XCTAssertLessThanOrEqual(box.maxY, cell.maxY + 0.0001, "\(value)")
            XCTAssertGreaterThanOrEqual(box.minX, cell.minX - 1.0 / 3 - 0.0001, "\(value)")
            XCTAssertLessThanOrEqual(box.maxX, cell.maxX + 1.0 / 3 + 0.0001, "\(value)")
        }
    }

    func testTheRightArrowFillsTheCellFromItsLeftEdgeToItsRightEdge() {
        let box = Powerline.path(for: "\u{E0B0}", in: cell, scale: 2).boundingBoxOfPath
        XCTAssertEqual(box.minX, cell.minX - 0.5, accuracy: 0.0001)
        XCTAssertEqual(box.maxX, cell.maxX + 0.5, accuracy: 0.0001)
        XCTAssertEqual(box.minY, cell.minY, accuracy: 0.0001)
        XCTAssertEqual(box.maxY, cell.maxY, accuracy: 0.0001)
    }

    func testOutlinesAreAtLeastOneDevicePixelThick() {
        XCTAssertEqual(Powerline.lineWidth(cellWidth: 8, scale: 3), 1, accuracy: 0.0001)
        XCTAssertGreaterThanOrEqual(Powerline.lineWidth(cellWidth: 2, scale: 3), 1.0 / 3 - 0.0001)
    }
}
