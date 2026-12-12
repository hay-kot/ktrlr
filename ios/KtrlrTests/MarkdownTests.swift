import KtrlrCore
import XCTest

@testable import Ktrlr

final class MarkdownTests: XCTestCase {
    func testInlineRunsKeepTheirStylesAndText() {
        let runs = parseMarkdown(text: "a **bold** word, ~~old~~ and `code`")
        guard case .paragraph(let inline) = runs[0] else { return XCTFail("not a paragraph") }
        let styled = Markdown.inline(inline)
        XCTAssertEqual(String(styled.characters), "a bold word, old and code")
        XCTAssertEqual(styled.runs.filter { $0.inlinePresentationIntent?.contains(.stronglyEmphasized) == true }.count, 1)
        XCTAssertEqual(styled.runs.filter { $0.strikethroughStyle != nil }.count, 1)
        XCTAssertEqual(styled.runs.filter { $0.inlinePresentationIntent?.contains(.code) == true }.count, 1)
    }

    func testALinkWithASchemeIsTappableAndARelativeOneIsPlainText() {
        let styled = Markdown.inline([
            MdRun(text: "site", bold: false, italic: false, strike: false, code: false, link: "https://example.com"),
            MdRun(text: " file", bold: false, italic: false, strike: false, code: false, link: "src/main.rs"),
        ])
        XCTAssertEqual(styled.runs.compactMap(\.link), [URL(string: "https://example.com")!])
        XCTAssertEqual(String(styled.characters), "site file")
    }

    func testLineBreaksInARunStay() {
        XCTAssertEqual(String(Markdown.inline([MdRun(text: "two\nlines", bold: false, italic: false, strike: false, code: false, link: nil)]).characters), "two\nlines")
    }

    func testALongCodeBlockIsCutAtFortyLinesAndAShortOneIsNot() {
        let long = (1...55).map { "line \($0)" }.joined(separator: "\n")
        let cut = Markdown.cut(long)
        XCTAssertEqual(cut.hidden, 15)
        XCTAssertEqual(cut.shown.split(separator: "\n").count, 40)
        XCTAssertEqual(Markdown.cut("a\nb").hidden, 0)
        XCTAssertEqual(Markdown.cut("a\nb").shown, "a\nb")
    }

    func testTableAlignmentsMapToTextAndCellAlignment() {
        XCTAssertEqual(MarkdownTable.textAlignment(.right), .trailing)
        XCTAssertEqual(MarkdownTable.textAlignment(.center), .center)
        XCTAssertEqual(MarkdownTable.textAlignment(nil), .leading)
        XCTAssertEqual(MarkdownTable.frameAlignment(.right), .topTrailing)
        XCTAssertEqual(MarkdownTable.frameAlignment(.left), .topLeading)
    }

    @MainActor
    func testTheCacheReturnsTheSameParseForTheSameText() {
        XCTAssertEqual(MarkdownCache.parse("# a\n\n- b"), MarkdownCache.parse("# a\n\n- b"))
    }
}
