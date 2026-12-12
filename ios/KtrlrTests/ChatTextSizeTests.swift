import SwiftUI
import XCTest

@testable import Ktrlr

final class ChatTextSizeTests: XCTestCase {
    func testTheStepStaysInsideTheRange() {
        XCTAssertEqual(ChatTextSize.clamp(-9), ChatTextSize.range.lowerBound)
        XCTAssertEqual(ChatTextSize.clamp(9), ChatTextSize.range.upperBound)
        XCTAssertEqual(ChatTextSize.clamp(2), 2)
    }

    func testAPinchMovesTheStepFromWhereItBegan() {
        XCTAssertEqual(ChatTextSize.step(from: 0, magnification: 1), 0)
        XCTAssertEqual(ChatTextSize.step(from: 0, magnification: 1.13), 1)
        XCTAssertEqual(ChatTextSize.step(from: 1, magnification: 0.88), 0)
        XCTAssertEqual(ChatTextSize.step(from: 0, magnification: 100), ChatTextSize.range.upperBound)
        XCTAssertEqual(ChatTextSize.step(from: 0, magnification: 0.001), ChatTextSize.range.lowerBound)
    }

    func testTheSizeMovesFromTheSystemSizeAndStopsAtTheEnds() {
        XCTAssertEqual(ChatTextSize.size(.large, step: 0), .large)
        XCTAssertEqual(ChatTextSize.size(.large, step: 1), .xLarge)
        XCTAssertEqual(ChatTextSize.size(.large, step: -1), .medium)
        XCTAssertEqual(ChatTextSize.size(.xSmall, step: -3), .xSmall)
        XCTAssertEqual(ChatTextSize.size(.accessibility5, step: 4), .accessibility5)
    }
}
