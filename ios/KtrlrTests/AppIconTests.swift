import CoreGraphics
import Foundation
import ImageIO
import XCTest

final class AppIconTests: XCTestCase {
    private var appIconSet: URL {
        URL(fileURLWithPath: #filePath)
            .deletingLastPathComponent()
            .deletingLastPathComponent()
            .appendingPathComponent("Ktrlr/Assets.xcassets/AppIcon.appiconset")
    }

    // App Store and iOS reject a transparent marketing icon, so the source PNG must stay opaque.
    func testMarketingIconIsOpaqueSquareAt1024() throws {
        let url = appIconSet.appendingPathComponent("Icon-1024.png")
        let source = try XCTUnwrap(CGImageSourceCreateWithURL(url as CFURL, nil))
        let image = try XCTUnwrap(CGImageSourceCreateImageAtIndex(source, 0, nil))
        XCTAssertEqual(image.width, 1024)
        XCTAssertEqual(image.height, 1024)
        XCTAssertTrue([.none, .noneSkipLast, .noneSkipFirst].contains(image.alphaInfo), "\(image.alphaInfo)")
    }

    func testContentsListsTheMarketingIcon() throws {
        let data = try Data(contentsOf: appIconSet.appendingPathComponent("Contents.json"))
        let json = try XCTUnwrap(JSONSerialization.jsonObject(with: data) as? [String: Any])
        let images = try XCTUnwrap(json["images"] as? [[String: String]])
        XCTAssertEqual(images.count, 1)
        XCTAssertEqual(images.first?["filename"], "Icon-1024.png")
        XCTAssertEqual(images.first?["idiom"], "universal")
        XCTAssertEqual(images.first?["platform"], "ios")
        XCTAssertEqual(images.first?["size"], "1024x1024")
    }
}
