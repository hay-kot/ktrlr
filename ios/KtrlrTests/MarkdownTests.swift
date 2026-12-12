import XCTest

@testable import Ktrlr

final class MarkdownTests: XCTestCase {
    func testParagraphsHeadingsItemsQuotesAndFencedCodeBecomeBlocks() {
        let text = """
            ## Plan

            I will add **tags**.
            Then test.

            - schema
            * model
            2. second step
            > a note

            ```sql
            SELECT 1;
            ```
            Done.
            """
        XCTAssertEqual(
            Markdown.blocks(text),
            [
                .heading(level: 2, text: "Plan"),
                .paragraph("I will add **tags**.\nThen test."),
                .item(marker: "\u{2022}", text: "schema"),
                .item(marker: "\u{2022}", text: "model"),
                .item(marker: "2.", text: "second step"),
                .quote("a note"),
                .code(language: "sql", text: "SELECT 1;"),
                .paragraph("Done."),
            ])
    }

    func testAFenceThatIsStillStreamingIsCodeToTheEnd() {
        XCTAssertEqual(Markdown.blocks("Look:\n```\nlet x = 1\nlet y"), [.paragraph("Look:"), .code(language: nil, text: "let x = 1\nlet y")])
    }

    func testAHashWithoutASpaceAndANumberWithoutAStopAreText() {
        XCTAssertEqual(Markdown.blocks("#hashtag\n2024 was a year"), [.paragraph("#hashtag\n2024 was a year")])
    }

    func testInlineStylingIsReadAndPlainTextSurvives() {
        let styled = Markdown.inline("a **bold** word and `code`")
        XCTAssertEqual(String(styled.characters), "a bold word and code")
        XCTAssertEqual(styled.runs.filter { $0.inlinePresentationIntent?.contains(.stronglyEmphasized) == true }.count, 1)
        XCTAssertEqual(String(Markdown.inline("two\nlines").characters), "two\nlines", "line breaks stay")
    }
}
