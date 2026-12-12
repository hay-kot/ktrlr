import XCTest
import UIKit

@testable import Ktrlr

final class AttachmentRulesTests: XCTestCase {
    func testImagesAreTheFormatsTheDesktopSendsAsImages() {
        for name in ["a.png", "A.JPG", "b.jpeg", "c.gif", "d.webp", "e.bmp"] { XCTAssertTrue(AttachmentRules.isImage(name: name), name) }
        for name in ["a.svg", "notes.txt", "a.heic", "noext"] { XCTAssertFalse(AttachmentRules.isImage(name: name), name) }
    }

    func testRefusalUsesTheDesktopsWords() {
        XCTAssertNil(AttachmentRules.refusal(name: "a", bytes: 10, limit: 10))
        XCTAssertEqual(AttachmentRules.refusal(name: "big.bin", bytes: 129 * 1024 * 1024 - 5, limit: 128 * 1024 * 1024), "big.bin is 129 MB; attachments take files up to 128 MB")
    }

    func testUniqueNameKeepsTheExtension() {
        XCTAssertEqual(AttachmentRules.uniqueName("a.png", taken: []), "a.png")
        XCTAssertEqual(AttachmentRules.uniqueName("a.png", taken: ["a.png"]), "a 2.png")
        XCTAssertEqual(AttachmentRules.uniqueName("a.png", taken: ["a.png", "a 2.png"]), "a 3.png")
        XCTAssertEqual(AttachmentRules.uniqueName("notes", taken: ["notes"]), "notes 2")
    }

    func testPhotoNameIsStampedInPosixDigits() {
        let date = Date(timeIntervalSince1970: 0)
        let name = AttachmentRules.photoName(at: date, ext: "jpg")
        XCTAssertTrue(name.hasPrefix("photo-") && name.hasSuffix(".jpg"), name)
        XCTAssertEqual(name.count, "photo-19700101-000000.jpg".count)
    }

    private func image(opaque: Bool) -> UIImage {
        let format = UIGraphicsImageRendererFormat()
        format.opaque = opaque
        format.scale = 1
        return UIGraphicsImageRenderer(size: CGSize(width: 8, height: 8), format: format).image { context in
            UIColor.red.setFill()
            context.fill(CGRect(x: 0, y: 0, width: 4, height: 8))
        }
    }

    func testPngAndJpegGoAsPicked() throws {
        let png = try XCTUnwrap(image(opaque: false).pngData())
        let jpeg = try XCTUnwrap(image(opaque: true).jpegData(compressionQuality: 0.5))
        XCTAssertEqual(AttachmentRules.photo(from: png)?.ext, "png")
        XCTAssertEqual(AttachmentRules.photo(from: png)?.data, png)
        XCTAssertEqual(AttachmentRules.photo(from: jpeg)?.ext, "jpg")
        XCTAssertEqual(AttachmentRules.photo(from: jpeg)?.data, jpeg)
    }

    func testOtherFormatsAreConvertedToJpegOrPngByTransparency() throws {
        func tiff(_ image: UIImage) throws -> Data {
            let out = NSMutableData()
            let destination = try XCTUnwrap(CGImageDestinationCreateWithData(out, "public.tiff" as CFString, 1, nil))
            CGImageDestinationAddImage(destination, try XCTUnwrap(image.cgImage), nil)
            XCTAssertTrue(CGImageDestinationFinalize(destination))
            return out as Data
        }
        let opaque = try XCTUnwrap(AttachmentRules.photo(from: try tiff(image(opaque: true))))
        XCTAssertEqual(opaque.ext, "jpg")
        XCTAssertNotNil(UIImage(data: opaque.data))
        let clear = try XCTUnwrap(AttachmentRules.photo(from: try tiff(image(opaque: false))))
        XCTAssertEqual(clear.ext, "png")
    }

    func testNonImageDataIsRefused() {
        XCTAssertNil(AttachmentRules.photo(from: Data("not a picture".utf8)))
    }

    func testThumbnailIsCutDownToItsSize() throws {
        let big = UIGraphicsImageRenderer(size: CGSize(width: 600, height: 300)).image { $0.cgContext.fill(CGRect(x: 0, y: 0, width: 600, height: 300)) }
        let thumb = try XCTUnwrap(AttachmentRules.thumbnail(from: try XCTUnwrap(big.pngData()), maxPixel: 100))
        XCTAssertEqual(max(thumb.size.width * thumb.scale, thumb.size.height * thumb.scale), 100, accuracy: 1)
    }
}

@MainActor
final class AttachmentTrayTests: XCTestCase {
    func testAnOversizeFileIsRefusedWithAReasonAndNotKept() {
        let tray = AttachmentTray(limit: 4)
        XCTAssertFalse(tray.add(name: "big.bin", data: Data(count: 5)))
        XCTAssertTrue(tray.isEmpty)
        XCTAssertEqual(tray.problem, "big.bin is 1 MB; attachments take files up to 0 MB")
    }

    func testDuplicateNamesGetNumbersAndImagesGetThumbnails() throws {
        let tray = AttachmentTray(limit: 1 << 20)
        let png = try XCTUnwrap(UIGraphicsImageRenderer(size: CGSize(width: 4, height: 4)).image { $0.cgContext.fill(CGRect(x: 0, y: 0, width: 4, height: 4)) }.pngData())
        tray.add(name: "a.png", data: png)
        tray.add(name: "a.png", data: png)
        tray.add(name: "notes.txt", data: Data("hi".utf8))
        XCTAssertEqual(tray.items.map(\.name), ["a.png", "a 2.png", "notes.txt"])
        XCTAssertEqual(tray.items.map { $0.thumbnail != nil }, [true, true, false])
    }

    func testRemoveAndClearEmptyTheTray() {
        let tray = AttachmentTray(limit: 100)
        tray.add(name: "a", data: Data(count: 1))
        tray.add(name: "b", data: Data(count: 1))
        tray.remove(tray.items[0].id)
        XCTAssertEqual(tray.items.map(\.name), ["b"])
        tray.clear()
        XCTAssertTrue(tray.isEmpty)
    }

    func testUploadedFilesKeepTheirPathsAndAreNotPending() {
        let tray = AttachmentTray(limit: 100)
        tray.add(name: "a", data: Data(count: 1))
        tray.add(name: "b", data: Data(count: 1))
        let first = tray.items[0].id
        tray.setUploading(first, true)
        XCTAssertTrue(tray.items[0].uploading)
        tray.setPath(first, "/m/a/a")
        XCTAssertFalse(tray.items[0].uploading)
        XCTAssertEqual(tray.paths, ["/m/a/a"])
        XCTAssertEqual(tray.pending.map(\.name), ["b"])
    }

    func testProblemsAddUpUntilDismissed() {
        let tray = AttachmentTray(limit: 100)
        tray.report("one")
        tray.report("two")
        XCTAssertEqual(tray.problem, "one\ntwo")
        tray.dismissProblem()
        XCTAssertNil(tray.problem)
    }

    func testAFolderIsRefusedByName() async throws {
        let folder = FileManager.default.temporaryDirectory.appendingPathComponent("attach-folder-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: folder) }
        let tray = AttachmentTray(limit: 100)
        await tray.load(files: [folder])
        XCTAssertTrue(tray.isEmpty)
        XCTAssertEqual(tray.problem, "\(folder.lastPathComponent) is a folder; pick its files instead")
        XCTAssertEqual(tray.loading, 0)
    }

    func testAFileIsReadAndAHugeOneRefusedBeforeItIsRead() async throws {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent("attach-files-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: dir) }
        let small = dir.appendingPathComponent("small.txt")
        let large = dir.appendingPathComponent("large.bin")
        try Data("hello".utf8).write(to: small)
        try Data(count: 50).write(to: large)
        let tray = AttachmentTray(limit: 10)
        await tray.load(files: [small, large])
        XCTAssertEqual(tray.items.map(\.name), ["small.txt"])
        XCTAssertEqual(tray.items.first?.data, Data("hello".utf8))
        XCTAssertEqual(tray.problem, "large.bin is 1 MB; attachments take files up to 0 MB")
    }
}

final class ComposerAttachmentActionTests: XCTestCase {
    func testFilesWithNoTextSendEvenWhileATurnRuns() {
        XCTAssertEqual(ComposerAction.primary(working: true, hasText: false, hasAttachments: true), .send)
        XCTAssertEqual(ComposerAction.primary(working: false, hasText: false, hasAttachments: true), .send)
        XCTAssertEqual(ComposerAction.primary(working: true, hasText: false, hasAttachments: false), .stop)
    }
}
