import KtrlrCore
import SwiftUI
import XCTest

@testable import Ktrlr

@MainActor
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
        XCTAssertEqual(Markdown.cut(long.replacingOccurrences(of: "\n", with: "\r\n")).hidden, 15, "any line end counts")
        XCTAssertEqual(Markdown.cut("a\nb").hidden, 0)
        XCTAssertEqual(Markdown.cut("a\nb").shown, "a\nb")
    }

    func testALongPlainTextDrawsOnePageOfIt() {
        func height<V: View>(_ view: V) -> CGFloat {
            UIHostingController(rootView: view.frame(width: 402).environment(\.theme, .hive)).sizeThatFits(in: CGSize(width: 402, height: CGFloat.infinity)).height
        }
        let line = height(Text("a"))
        let long = String(repeating: "a line\n", count: 3000)
        for (name, drawn) in [("text", height(PlainText(text: long))), ("message", height(MarkdownText(text: long))), ("question", height(QuestionWords(text: long, font: .body)))] {
            XCTAssertGreaterThan(drawn, line * CGFloat(Markdown.pageLines) * 0.9, name)
            XCTAssertLessThan(drawn, line * CGFloat(Markdown.pageLines) * 1.5, name)
        }
    }

    func testAnEmptyQuoteKeepsItsBar() {
        let quote = UIHostingController(rootView: MarkdownText(text: ">").environment(\.theme, .hive))
        XCTAssertGreaterThan(quote.sizeThatFits(in: CGSize(width: 402, height: 800)).height, 0)
    }

    func testTableAlignmentsMapToTextAndCellAlignment() {
        XCTAssertEqual(MarkdownTable.textAlignment(.right), .trailing)
        XCTAssertEqual(MarkdownTable.textAlignment(.center), .center)
        XCTAssertEqual(MarkdownTable.textAlignment(nil), .leading)
        XCTAssertEqual(MarkdownTable.frameAlignment(.right), .topTrailing)
        XCTAssertEqual(MarkdownTable.frameAlignment(.left), .topLeading)
    }
}
